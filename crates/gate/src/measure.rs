//! Clean-check measurement: `gate measure compare|record|rebaseline` (D55).

mod budget;
mod entries;
mod instance_bytes;
mod render;

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::failure::Failure;

const COMMAND: &str = "cargo check --workspace --exclude reference_1_101 --locked --offline";
const FAILED: &str = "failed";
const MEASUREMENT_FAILED: &str = "measurement failed";

#[derive(Debug, Default)]
struct Opts {
    stage_arg: Option<String>,
    hyperfine: Option<PathBuf>,
    metadata: Option<PathBuf>,
    host_class: String,
    measured_at: String,
    revision: String,
    host: String,
    processor: String,
    gate_full_elapsed: Option<PathBuf>,
    quickstart_elapsed: Option<PathBuf>,
    owner_yes_date: String,
}

#[derive(Debug, Deserialize)]
struct Hyper {
    results: Vec<HyperResult>,
}

#[derive(Debug, Deserialize)]
struct HyperResult {
    measurements: Vec<Meas>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Meas {
    Number(f64),
    Obj {
        #[serde(default)]
        time_wall_clock: Option<Metric>,
        #[serde(default)]
        time: Option<f64>,
        #[serde(default)]
        exit_code: Option<i32>,
    },
}

#[derive(Debug, Deserialize)]
struct Metric {
    value: f64,
}

#[derive(Debug, Deserialize)]
struct Metadata {
    packages: Vec<serde::de::IgnoredAny>,
}

#[derive(Clone, Debug)]
struct Budget {
    section: String,
    host: String,
    value: f64,
    median: Option<f64>,
}

use budget::compare;
use entries::{rebaseline, record};

type Table = toml::Table;

pub(crate) fn dispatch(args: &[String]) -> Result<(), Failure> {
    let Some((mode, rest)) = args.split_first() else {
        return Err(Failure::tool(
            "usage: gate measure compare|record <stage>|rebaseline <stage>|instance-bytes <dir>",
        ));
    };
    match mode.as_str() {
        "compare" => compare_mode(rest),
        "instance-bytes" => instance_bytes::command(rest),
        "record" => stage_mode(rest, record),
        "rebaseline" => stage_mode(rest, rebaseline),
        _ => Err(Failure::tool(format!("unknown measure mode: {mode}"))),
    }
}

fn compare_mode(args: &[String]) -> Result<(), Failure> {
    let opts = parse_compare(args)?;
    let stage = read_stage()?;
    let times = hyperfine_times(&opts)?;
    compare(&stage, &opts, &times)
}

fn stage_mode(
    args: &[String],
    write: fn(&str, &Opts, &[f64]) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let opts = parse_stage_options(args)?;
    let stage = read_stage()?;
    check_stage_arg(&opts, &stage)?;
    let times = hyperfine_times(&opts)?;
    write(&stage, &opts, &times)
}

fn parse_compare(args: &[String]) -> Result<Opts, Failure> {
    parse_flags(args, None)
}

fn parse_stage_options(args: &[String]) -> Result<Opts, Failure> {
    let (stage_arg, rest) = args
        .split_first()
        .ok_or_else(|| Failure::tool(MEASUREMENT_FAILED))?;
    parse_flags(rest, Some(stage_arg.clone()))
}

fn parse_flags(args: &[String], stage_arg: Option<String>) -> Result<Opts, Failure> {
    let mut opts = Opts {
        stage_arg,
        ..Opts::default()
    };
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        if let Some(field) = text_field(&mut opts, flag) {
            *field = iter.next().cloned().unwrap_or_default();
        } else {
            *path_field(&mut opts, flag)? = iter.next().map(PathBuf::from);
        }
    }
    if opts.hyperfine.is_none() {
        return Err(Failure::tool(MEASUREMENT_FAILED));
    }
    Ok(opts)
}

fn text_field<'a>(opts: &'a mut Opts, flag: &str) -> Option<&'a mut String> {
    match flag {
        "--host-class" => Some(&mut opts.host_class),
        "--measured-at" => Some(&mut opts.measured_at),
        "--revision" => Some(&mut opts.revision),
        "--host" => Some(&mut opts.host),
        "--processor" => Some(&mut opts.processor),
        "--owner-yes-date" => Some(&mut opts.owner_yes_date),
        _ => None,
    }
}

fn path_field<'a>(opts: &'a mut Opts, flag: &str) -> Result<&'a mut Option<PathBuf>, Failure> {
    match flag {
        "--hyperfine" => Ok(&mut opts.hyperfine),
        "--metadata" => Ok(&mut opts.metadata),
        "--gate-full-elapsed" => Ok(&mut opts.gate_full_elapsed),
        "--quickstart-elapsed" => Ok(&mut opts.quickstart_elapsed),
        other => Err(Failure::tool(format!("unknown flag: {other}"))),
    }
}

fn read_stage() -> Result<String, Failure> {
    let bytes =
        std::fs::read("crates/gate/stage").map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    let text = String::from_utf8(bytes).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    let valid = (0..=10).any(|n| text == format!("S{n}"));
    if valid {
        Ok(text)
    } else {
        Err(Failure::tool(MEASUREMENT_FAILED))
    }
}

fn stage_num(stage: &str) -> u32 {
    stage[1..].parse().unwrap_or(0)
}

fn check_stage_arg(opts: &Opts, stage: &str) -> Result<(), Failure> {
    if opts.stage_arg.as_deref() == Some(stage.to_lowercase().as_str()) {
        Ok(())
    } else {
        Err(Failure::tool(MEASUREMENT_FAILED))
    }
}

fn hyperfine_times(opts: &Opts) -> Result<Vec<f64>, Failure> {
    let path = opts.hyperfine.as_deref().unwrap_or(Path::new(""));
    let bytes = std::fs::read(path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    let hyper: Hyper =
        sonic_rs::from_slice(&bytes).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    let result = hyper
        .results
        .first()
        .ok_or_else(|| Failure::tool(MEASUREMENT_FAILED))?;
    let times = meas_times(result)?;
    if times.len() != 5 || times.iter().any(|t| !t.is_finite() || *t < 0.0) {
        return Err(Failure::tool(MEASUREMENT_FAILED));
    }
    Ok(times)
}

fn meas_times(result: &HyperResult) -> Result<Vec<f64>, Failure> {
    for meas in &result.measurements {
        if exit_failed(meas) {
            return Err(Failure::tool(MEASUREMENT_FAILED));
        }
    }
    if result.measurements.len() != 5 {
        return Err(Failure::tool(MEASUREMENT_FAILED));
    }
    let mut out = Vec::new();
    for meas in &result.measurements {
        let value = match meas {
            Meas::Number(value) => Some(*value),
            Meas::Obj {
                time_wall_clock,
                time,
                ..
            } => time_wall_clock.as_ref().map(|m| m.value).or(*time),
        };
        out.push(value.ok_or_else(|| Failure::tool(MEASUREMENT_FAILED))?);
    }
    Ok(out)
}

fn exit_failed(meas: &Meas) -> bool {
    matches!(
        meas,
        Meas::Obj {
            exit_code: Some(code),
            ..
        } if *code != 0
    )
}

fn median(times: &[f64]) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

fn budget_of(median: f64) -> f64 {
    (median * 1.1).ceil()
}

fn budget_value(median: f64) -> Result<toml::Value, Failure> {
    Ok(toml::Value::Integer(
        format!("{:.0}", budget_of(median))
            .parse()
            .map_err(|_| Failure::tool(MEASUREMENT_FAILED))?,
    ))
}

pub(crate) fn quickstart_verdict(elapsed_s: f64) -> &'static str {
    if elapsed_s <= 300.0 { "met" } else { "missed" }
}

fn measurement_path(stage: &str) -> PathBuf {
    PathBuf::from(format!(
        "crates/gate/measurements/{}.toml",
        stage.to_lowercase()
    ))
}

fn read_table(path: &Path) -> Result<Table, Failure> {
    if !path.exists() {
        return Ok(Table::new());
    }
    let text = std::fs::read_to_string(path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    text.parse::<Table>()
        .map_err(|_| Failure::tool(MEASUREMENT_FAILED))
}

fn parse_table(text: &str) -> Result<Table, Failure> {
    text.parse::<Table>()
        .map_err(|_| Failure::tool(MEASUREMENT_FAILED))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_entry_holding_five_times_is_refused() {
        check_single_entry();
    }

    #[test]
    fn quickstart_verdict_boundary() {
        check_quickstart_verdict();
    }

    fn check_quickstart_verdict() {
        assert_eq!(quickstart_verdict(300.0), "met");
        assert_eq!(quickstart_verdict(300.0_f64.next_up()), "missed");
        let met: f64 = format!("{:?}", 300.0).parse().unwrap();
        let missed: f64 = format!("{:?}", 300.0_f64.next_up()).parse().unwrap();
        assert_eq!(quickstart_verdict(met), "met");
        assert_eq!(quickstart_verdict(missed), "missed");
    }

    fn check_single_entry() {
        let result: HyperResult =
            sonic_rs::from_str(r#"{"measurements":[{"times":[1,1,1,1,1]}]}"#).unwrap();
        assert!(meas_times(&result).is_err());
    }
}
