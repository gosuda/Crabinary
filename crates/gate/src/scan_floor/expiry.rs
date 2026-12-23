//! Expiry forms of an Exceptions row and whether they have passed.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::git;
use crate::failure::Failure;

const ADAPTER_PATH: &str = "crates/reference_1_100/src/entry.rs";

/// `Ok(true)` if passed, `Ok(false)` if live, `Err` if the form is not allowed.
pub(super) fn passed(
    root: &Path,
    stage: u32,
    path: &str,
    expiry: &str,
) -> Result<Option<bool>, Failure> {
    if expiry == "when the adapter is removed" {
        return Ok((path == ADAPTER_PATH).then_some(false));
    }
    if let Some(gate) = exit_gate(expiry) {
        let passed = if gate < 10 {
            stage > gate
        } else {
            stage == 10 && final_measured(root)?
        };
        return Ok(Some(passed));
    }
    Ok(date(expiry).map(|day| today() > day))
}

fn exit_gate(expiry: &str) -> Option<u32> {
    let number = expiry.strip_prefix('S')?.strip_suffix(" exit gate")?;
    number.parse().ok().filter(|&n| n <= 10)
}

fn final_measured(root: &Path) -> Result<bool, Failure> {
    let path = "crates/gate/measurements/s10.toml";
    let Some(text) = git::show(root, path)? else {
        return Ok(false);
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| Failure::tool(format!("origin/main:{path}: {e}")))?;
    Ok(table.contains_key("clean_check"))
}

/// Days since 1970-01-01 of a valid `YYYY-MM-DD` date.
pub(super) fn date(text: &str) -> Option<i64> {
    let [year, month, day] = fields(text)?;
    let days = days_from_civil(year, month, day);
    ((1..=12).contains(&month) && civil_matches(days, year, month, day)).then_some(days)
}

fn fields(text: &str) -> Option<[i64; 3]> {
    let shaped = text.len() == 10
        && text.char_indices().all(|(at, c)| {
            if at == 4 || at == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !shaped {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse().ok() };
    Some([number(0..4)?, number(5..7)?, number(8..10)?])
}

fn civil_matches(days: i64, year: i64, month: i64, day: i64) -> bool {
    let next = if month == 12 {
        days_from_civil(year + 1, 1, 1)
    } else {
        days_from_civil(year, month + 1, 1)
    };
    day >= 1 && days < next && days_from_civil(year, month, 1) <= days
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let shifted = (month + 9) % 12;
    let of_year = (153 * shifted + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn today() -> i64 {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    i64::try_from(seconds / 86_400).unwrap_or(i64::MAX)
}
