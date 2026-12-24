//! The `record` and `rebaseline` entries.

use super::render::write_table;
use super::{
    COMMAND, MEASUREMENT_FAILED, Metadata, Opts, Table, budget_of, budget_value, measurement_path,
    median, quickstart_verdict, read_table, stage_num,
};
use crate::failure::Failure;

fn float_table(mut table: Table, entries: Vec<(&str, toml::Value)>) -> Table {
    for (key, value) in entries {
        table.insert(key.to_string(), value);
    }
    table
}

fn package_count(opts: &Opts) -> Result<usize, Failure> {
    let path = opts
        .metadata
        .as_ref()
        .ok_or_else(|| Failure::tool(MEASUREMENT_FAILED))?;
    let bytes = std::fs::read(path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    let meta: Metadata =
        sonic_rs::from_slice(&bytes).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    Ok(meta.packages.len())
}

fn gate_full_elapsed(opts: &Opts, stage: &str) -> Result<Option<u64>, Failure> {
    if let Some(path) = &opts.gate_full_elapsed {
        let text = std::fs::read_to_string(path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
        return text
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| Failure::tool(MEASUREMENT_FAILED));
    }
    if stage_num(stage) == 0 {
        Ok(None)
    } else {
        Err(Failure::tool(MEASUREMENT_FAILED))
    }
}

fn quickstart_elapsed(opts: &Opts, stage: &str) -> Result<Option<(f64, String)>, Failure> {
    if let Some(path) = &opts.quickstart_elapsed {
        let text = std::fs::read_to_string(path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
        let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let (Some(elapsed_line), Some(stamp)) = (lines.next(), lines.next()) else {
            return Err(Failure::tool(MEASUREMENT_FAILED));
        };
        if lines.next().is_some() {
            return Err(Failure::tool(MEASUREMENT_FAILED));
        }
        let elapsed: f64 = elapsed_line
            .parse()
            .map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
        if !elapsed.is_finite() || elapsed < 0.0 || !is_utc_stamp(stamp.as_bytes()) {
            return Err(Failure::tool(MEASUREMENT_FAILED));
        }
        Ok(Some((elapsed, stamp.to_string())))
    } else if stage_num(stage) == 0 {
        Ok(None)
    } else {
        Err(Failure::tool(MEASUREMENT_FAILED))
    }
}

fn require_host(opts: &Opts) -> Result<(), Failure> {
    if opts.host_class.is_empty() || opts.host_class == "local" {
        Err(Failure::tool("host class missing"))
    } else {
        Ok(())
    }
}

fn require_stamp_and_revision(opts: &Opts) -> Result<(), Failure> {
    let revision_ok = (7..=64).contains(&opts.revision.len())
        && opts.revision.bytes().all(|b| b.is_ascii_hexdigit());
    if is_utc_stamp(opts.measured_at.as_bytes()) && revision_ok {
        Ok(())
    } else {
        Err(Failure::tool(MEASUREMENT_FAILED))
    }
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn fixed_digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |value, byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + u32::from(byte - b'0'))
    })
}

/// Whether the bytes read a real calendar date as `YYYY-MM-DD`.
fn is_utc_date(date: &[u8]) -> bool {
    const SHAPE: &[u8] = b"0000-00-00";
    if date.len() != SHAPE.len() || date[4] != b'-' || date[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (
        fixed_digits(&date[0..4]),
        fixed_digits(&date[5..7]),
        fixed_digits(&date[8..10]),
    ) else {
        return false;
    };
    let last_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => return false,
    };
    (1..=last_day).contains(&day)
}

/// Whether the bytes read a real calendar date and clock time as
/// `YYYY-MM-DDTHH:MM:SSZ`, with `0` standing for a digit.
fn is_utc_stamp(stamp: &[u8]) -> bool {
    const SHAPE: &[u8] = b"0000-00-00T00:00:00Z";
    const SEPARATORS: [(usize, u8); 6] = [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'Z'),
    ];
    if stamp.len() != SHAPE.len() {
        return false;
    }
    if !is_utc_date(&stamp[0..10]) {
        return false;
    }
    if !SEPARATORS
        .iter()
        .all(|&(pos, separator)| stamp[pos] == separator)
    {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (
        fixed_digits(&stamp[11..13]),
        fixed_digits(&stamp[14..16]),
        fixed_digits(&stamp[17..19]),
    ) else {
        return false;
    };
    hour < 24 && minute < 60 && second <= 60
}

fn elapsed_tables(opts: &Opts, stage: &str) -> Result<Vec<(&'static str, Table)>, Failure> {
    let mut rows = Vec::new();
    if let Some(elapsed) = gate_full_elapsed(opts, stage)? {
        let mut gate_full = Table::new();
        gate_full.insert(
            "elapsed_s".to_string(),
            toml::Value::Integer(i64::try_from(elapsed).unwrap_or(i64::MAX)),
        );
        gate_full.insert("target_s".to_string(), toml::Value::Integer(520));
        rows.push(("gate_full", gate_full));
    }
    if let Some((elapsed, measured_at)) = quickstart_elapsed(opts, stage)? {
        let mut quickstart = Table::new();
        quickstart.insert("elapsed_s".to_string(), toml::Value::Float(elapsed));
        quickstart.insert(
            "verdict".to_string(),
            toml::Value::String(quickstart_verdict(elapsed).to_string()),
        );
        quickstart.insert(
            "command".to_string(),
            toml::Value::String(
                "target/debug/gate docs --quickstart crates/gate/cases/quickstart".to_string(),
            ),
        );
        quickstart.insert(
            "host_class".to_string(),
            toml::Value::String(opts.host_class.clone()),
        );
        quickstart.insert("measured_at".to_string(), toml::Value::String(measured_at));
        quickstart.insert("host".to_string(), toml::Value::String(opts.host.clone()));
        quickstart.insert(
            "processor".to_string(),
            toml::Value::String(opts.processor.clone()),
        );
        rows.push(("quickstart", quickstart));
    }
    Ok(rows)
}

pub(super) fn record(stage: &str, opts: &Opts, times: &[f64]) -> Result<(), Failure> {
    require_stamp_and_revision(opts)?;
    require_host(opts)?;
    let count = package_count(opts)?;
    let path = measurement_path(stage);
    let mut table = read_table(&path)?;
    let med = median(times);
    let clean = float_table(
        Table::new(),
        vec![
            ("median_s", toml::Value::Float(med)),
            ("budget_s", budget_value(med)?),
            ("host_class", toml::Value::String(opts.host_class.clone())),
            (
                "measured_revision",
                toml::Value::String(opts.revision.clone()),
            ),
            ("measured_at", toml::Value::String(opts.measured_at.clone())),
            (
                "runs_s",
                toml::Value::Array(times.iter().map(|t| toml::Value::Float(*t)).collect()),
            ),
            (
                "min_s",
                toml::Value::Float(times.iter().copied().fold(f64::INFINITY, f64::min)),
            ),
            (
                "max_s",
                toml::Value::Float(times.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
            ),
            ("command", toml::Value::String(COMMAND.to_string())),
            ("host", toml::Value::String(opts.host.clone())),
            ("processor", toml::Value::String(opts.processor.clone())),
            (
                "package_count",
                toml::Value::Integer(i64::try_from(count).unwrap_or(i64::MAX)),
            ),
        ],
    );
    table.insert("clean_check".to_string(), toml::Value::Table(clean));
    for (name, extra) in elapsed_tables(opts, stage)? {
        table.insert(name.to_string(), toml::Value::Table(extra));
    }
    write_table(&path, &table)?;
    println!("median_s={med} budget_s={}", budget_of(med));
    Ok(())
}

pub(super) fn rebaseline(stage: &str, opts: &Opts, times: &[f64]) -> Result<(), Failure> {
    require_stamp_and_revision(opts)?;
    require_host(opts)?;
    if !is_utc_date(opts.owner_yes_date.as_bytes()) {
        return Err(Failure::tool(MEASUREMENT_FAILED));
    }
    let path = measurement_path(stage);
    let mut table = read_table(&path)?;
    if table.contains_key("rebaseline") {
        return Err(Failure::tool(MEASUREMENT_FAILED));
    }
    let med = median(times);
    let entry = float_table(
        Table::new(),
        vec![
            ("median_s", toml::Value::Float(med)),
            ("budget_s", budget_value(med)?),
            ("host_class", toml::Value::String(opts.host_class.clone())),
            (
                "measured_revision",
                toml::Value::String(opts.revision.clone()),
            ),
            ("measured_at", toml::Value::String(opts.measured_at.clone())),
            (
                "owner_yes_date",
                toml::Value::String(opts.owner_yes_date.clone()),
            ),
        ],
    );
    table.insert("rebaseline".to_string(), toml::Value::Table(entry));
    write_table(&path, &table)?;
    println!("median_s={med} budget_s={}", budget_of(med));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_utc_date() {
        assert!(is_utc_date(b"2024-02-29"));
        assert!(!is_utc_date(b"2023-02-29"));
        assert!(!is_utc_date(b"2024-13-01"));
        assert!(!is_utc_date(b"2024-02-00"));
    }

    fn check_utc_stamp() {
        assert!(is_utc_stamp(b"2024-02-29T12:34:56Z"));
        assert!(!is_utc_stamp(b"2024-13-01T12:34:56Z"));
        assert!(!is_utc_stamp(b"2023-02-29T12:34:56Z"));
        assert!(!is_utc_stamp(b"2024-02-29T24:00:00Z"));
        assert!(!is_utc_stamp(b"2024-02-29T12:60:00Z"));
        assert!(is_utc_stamp(b"2024-02-29T12:34:60Z"));
    }

    fn check_quickstart_elapsed_text() {
        let stamp = "2024-02-29T12:34:56Z";
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        for (elapsed, verdict) in [
            (300.0_f64, "met"),
            (f64::from_bits(300.0_f64.to_bits() + 1), "missed"),
        ] {
            let path = std::env::temp_dir().join(format!(
                "gate-quickstart-elapsed-{}-{nonce}-{}.txt",
                std::process::id(),
                elapsed.to_bits()
            ));
            let text = format!("{elapsed:?}\n{stamp}\n");
            std::fs::write(&path, text).expect("quickstart elapsed driver file should write");
            let opts = Opts {
                quickstart_elapsed: Some(path.to_string_lossy().into_owned().into()),
                ..Default::default()
            };
            let (parsed, measured_at) = quickstart_elapsed(&opts, "S1")
                .expect("quickstart elapsed driver file should parse")
                .expect("quickstart elapsed should be present");
            assert_eq!(parsed, elapsed);
            assert_eq!(measured_at, stamp);
            assert_eq!(quickstart_verdict(parsed).to_string(), verdict);
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn utc_date_accepts_leap_day_and_rejects_non_calendar_dates() {
        check_utc_date();
    }

    #[test]
    fn utc_stamp_accepts_leap_day_and_rejects_month_13() {
        check_utc_stamp();
    }

    #[test]
    fn quickstart_elapsed_text_written_with_debug_parses_back_to_same_value() {
        check_quickstart_elapsed_text();
    }
}
