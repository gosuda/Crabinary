//! Budget lookup and the `compare` mode.

use std::collections::BTreeMap;
use std::path::Path;

use super::{
    Budget, FAILED, MEASUREMENT_FAILED, Opts, Table, budget_of, median, parse_table, read_table,
    stage_num,
};
use crate::failure::Failure;

fn num(table: &Table, key: &str) -> Option<f64> {
    match table.get(key) {
        Some(toml::Value::Float(v)) => Some(*v),
        Some(toml::Value::Integer(v)) => Some(f64::from(i32::try_from(*v).unwrap_or(i32::MAX))),
        _ => None,
    }
}

fn budgets(table: &Table) -> Vec<Budget> {
    let mut out = Vec::new();
    for section in ["clean_check", "rebaseline"] {
        if let Some(toml::Value::Table(inner)) = table.get(section) {
            push_budget(&mut out, section, inner);
        }
    }
    if let Some(toml::Value::Table(map)) = table.get("budgets") {
        push_map_budgets(&mut out, map);
    }
    out
}

fn push_map_budgets(out: &mut Vec<Budget>, map: &Table) {
    for (host, value) in map {
        let toml::Value::Table(inner) = value else {
            continue;
        };
        let mut budget = Budget {
            section: "budgets".to_string(),
            host: host.clone(),
            value: num(inner, "budget_s").unwrap_or(f64::NAN),
            median: num(inner, "median_s"),
        };
        if budget.host.is_empty() {
            budget.host = inner
                .get("host_class")
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_string();
        }
        out.push(budget);
    }
}

fn push_budget(out: &mut Vec<Budget>, section: &str, inner: &Table) {
    let Some(value) = num(inner, "budget_s") else {
        return;
    };
    out.push(Budget {
        section: section.to_string(),
        host: inner
            .get("host_class")
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        value,
        median: num(inner, "median_s"),
    });
}

fn candidate_files() -> Result<BTreeMap<String, Table>, Failure> {
    let mut map = BTreeMap::new();
    let dir = Path::new("crates/gate/measurements");
    if !dir.exists() {
        return Ok(map);
    }
    let entries = std::fs::read_dir(dir).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let key = path.to_string_lossy().replace('\\', "/");
        map.insert(key, read_table(&path)?);
    }
    Ok(map)
}

fn git(args: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(&name);
        }
    }
    command
        .env("GIT_CONFIG_GLOBAL", platform::fs::null_device())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let output = command.args(args).output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

fn base_revision() -> Result<String, Failure> {
    let push_main = std::env::var("GITHUB_EVENT_NAME").as_deref() == Ok("push")
        && std::env::var("GITHUB_REF").as_deref() == Ok("refs/heads/main");
    let rev = if push_main { "HEAD^1" } else { "origin/main" };
    git(&["rev-parse", "--verify", &format!("{rev}^{{commit}}")])
        .map(|_| rev.to_string())
        .ok_or_else(|| Failure::tool("no base revision"))
}

fn check_self_budgets(files: &BTreeMap<String, Table>) -> Result<(), Failure> {
    for table in files.values() {
        if budgets(table).iter().any(budget_over) {
            return Err(Failure::finding(FAILED));
        }
    }
    Ok(())
}

fn budget_over(budget: &Budget) -> bool {
    budget
        .median
        .is_some_and(|med| budget.value > budget_of(med))
}

fn check_removals(base: &str, files: &BTreeMap<String, Table>) -> Result<(), Failure> {
    let listing = git(&[
        "ls-tree",
        "-r",
        "--name-only",
        base,
        "--",
        "crates/gate/measurements/",
    ])
    .ok_or_else(|| Failure::tool("no base revision"))?;
    for path in listing.lines().filter(|p| {
        Path::new(p)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
    }) {
        check_one_removal(base, path, files)?;
    }
    Ok(())
}

fn check_one_removal(
    base: &str,
    path: &str,
    files: &BTreeMap<String, Table>,
) -> Result<(), Failure> {
    let text = git(&["show", &format!("{base}:{path}")])
        .ok_or_else(|| Failure::tool("no base revision"))?;
    let base_table = parse_table(&text)?;
    let Some(candidate) = files.get(path) else {
        return Err(Failure::finding(FAILED));
    };
    let candidate_budgets = budgets(candidate);
    for budget in budgets(&base_table) {
        let found = candidate_budgets
            .iter()
            .find(|b| b.section == budget.section && b.host == budget.host);
        let Some(found) = found else {
            return Err(Failure::finding(FAILED));
        };
        if found.value > budget.value {
            return Err(Failure::finding(FAILED));
        }
    }
    Ok(())
}

fn applicable_budget(stage: &str, host: &str, files: &BTreeMap<String, Table>) -> Option<f64> {
    if host.is_empty() || host == "local" {
        return None;
    }
    let num_stage = stage_num(stage);
    if num_stage == 10
        && let Some(found) = find_budget(
            files,
            "crates/gate/measurements/s10.toml",
            "clean_check",
            host,
        )
    {
        return Some(found);
    }
    let current = format!("crates/gate/measurements/s{num_stage}.toml");
    if let Some(found) = find_budget(files, &current, "rebaseline", host) {
        return Some(found);
    }
    if num_stage == 0 {
        return None;
    }
    let previous = format!("crates/gate/measurements/s{}.toml", num_stage - 1);
    find_budget(files, &previous, "clean_check", host)
}

fn find_budget(
    files: &BTreeMap<String, Table>,
    path: &str,
    section: &str,
    host: &str,
) -> Option<f64> {
    let table = files.get(path)?;
    budgets(table)
        .into_iter()
        .find(|b| b.section == section && b.host == host)
        .map(|b| b.value)
}

pub(super) fn compare(stage: &str, opts: &Opts, times: &[f64]) -> Result<(), Failure> {
    let files = candidate_files()?;
    check_self_budgets(&files)?;
    let base = base_revision()?;
    check_removals(&base, &files)?;
    let med = median(times);
    println!("median_s={med}");
    let Some(budget) = applicable_budget(stage, &opts.host_class, &files) else {
        println!("no budget entry for this host class");
        return Ok(());
    };
    if med > budget {
        return Err(Failure::finding(FAILED));
    }
    println!("budget_s={budget}");
    Ok(())
}
