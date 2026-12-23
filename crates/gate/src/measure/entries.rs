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

fn quickstart_elapsed(opts: &Opts, stage: &str) -> Result<Option<f64>, Failure> {
    if let Some(path) = &opts.quickstart_elapsed {
        let text = std::fs::read_to_string(path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
        let elapsed: f64 = text
            .trim()
            .parse()
            .map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
        if elapsed.is_finite() && elapsed >= 0.0 {
            Ok(Some(elapsed))
        } else {
            Err(Failure::tool(MEASUREMENT_FAILED))
        }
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

/// Whether the bytes read `YYYY-MM-DDTHH:MM:SSZ`, with `0` standing for a digit.
fn is_utc_stamp(stamp: &[u8]) -> bool {
    const SHAPE: &[u8] = b"0000-00-00T00:00:00Z";
    let fits = |(byte, shape): (&u8, &u8)| match shape {
        b'0' => byte.is_ascii_digit(),
        _ => byte == shape,
    };
    stamp.len() == SHAPE.len() && stamp.iter().zip(SHAPE).all(fits)
}

fn elapsed_tables(opts: &Opts, stage: &str) -> Result<Vec<(&'static str, Table)>, Failure> {
    let mut rows = Vec::new();
    if let Some(elapsed) = gate_full_elapsed(opts, stage)? {
        let mut gate_full = Table::new();
        gate_full.insert(
            "elapsed_s".to_string(),
            toml::Value::Integer(i64::try_from(elapsed).unwrap_or(i64::MAX)),
        );
        rows.push(("gate_full", gate_full));
    }
    if let Some(elapsed) = quickstart_elapsed(opts, stage)? {
        let mut quickstart = Table::new();
        quickstart.insert("elapsed_s".to_string(), toml::Value::Float(elapsed));
        quickstart.insert(
            "verdict".to_string(),
            toml::Value::String(quickstart_verdict(elapsed).to_string()),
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
    if opts.owner_yes_date.is_empty() {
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
