//! One case run: copy, control run, defect, working-tree check, rows, verdict.

use std::path::{Path, PathBuf};

use super::defect::{self, Changes, Edit};
use super::{Case, Observed, Request, Verdict, inventory, repo};
use crate::failure::Failure;

/// The rows of `scripts/check` in order, with the first stage of each.
const ROWS: [(&str, u8); 14] = [
    ("format", 0),
    ("gate-build", 0),
    ("manifests", 0),
    ("floor", 0),
    ("lint", 0),
    ("sloplint", 0),
    ("test", 0),
    ("linkage", 0),
    ("models", 1),
    ("adapter", 1),
    ("gate-slice", 0),
    ("audit", 2),
    ("gate-full", 1),
    ("cost", 0),
];
const AUTHORITY: [&str; 2] = [
    "crates/crabinary/grants.json",
    "crates/gate/corpus/epochs.json",
];

/// The disposable directory, removed on every exit.
struct Disposable(PathBuf);

impl Drop for Disposable {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("gate: {}: {error}", self.0.display());
        }
    }
}

impl Disposable {
    fn create(root: &Path, slug: &str) -> Result<Disposable, Failure> {
        let parent = std::env::var_os("RUNNER_TEMP")
            .map_or_else(|| root.join("target/gate/fault"), PathBuf::from);
        let path = parent.join(format!(
            "{slug}-{}",
            platform::process::current_process_id()
        ));
        std::fs::create_dir_all(&path).map_err(|error| Failure::at(&path, error))?;
        Ok(Disposable(path))
    }
}

/// The status and streams of one `scripts/check` run.
struct Checked {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Checked {
    /// The last row that reported a failure.
    fn row(&self) -> &str {
        self.stdout
            .lines()
            .rev()
            .filter_map(|line| line.strip_prefix("check: ")?.split_once(": fail"))
            .map(|(row, _)| row)
            .next()
            .unwrap_or("-")
    }

    fn cause(&self) -> &str {
        self.stdout.lines().last().unwrap_or_default()
    }

    fn holds(&self, finding: &str) -> bool {
        self.stdout.contains(finding) || self.stderr.contains(finding)
    }
}

pub(super) fn run(root: &Path, request: &Request) -> Result<Observed, Failure> {
    let disposable = Disposable::create(root, request.case.slug)?;
    let copy = disposable.0.as_path();
    prepare(root, copy, request)?;
    let rows = rows(request.case.row, request.stage);
    control(copy, request, &rows)?;
    let changes = defect::apply(copy, request)?;
    if !repo::only_in_working_tree(copy, &changes.paths)? {
        println!("fault harness: defect not in working tree only");
        return Err(Failure::tool("not run"));
    }
    let checked = check(copy, request, &rows)?;
    judge(request.case, &changes, &checked)
}

fn prepare(root: &Path, copy: &Path, request: &Request) -> Result<(), Failure> {
    let inventory = inventory::load(root)?;
    inventory::require(
        &inventory,
        request.case.edits.iter().filter_map(Edit::target),
    )?;
    inventory::copy(root, copy, &inventory)?;
    if let Some(state) = request.state.as_deref() {
        defect::budget::fixture(copy, state)?;
    }
    repo::commit(copy)?;
    same_inventory(copy, &inventory)
}

/// Before the clearance the commit must hold exactly the replacement inventory.
fn same_inventory(copy: &Path, inventory: &inventory::Inventory) -> Result<(), Failure> {
    if inventory.before_clearance && repo::tracked(copy)? != inventory.paths {
        return Err(Failure::tool(
            "infrastructure: the commit differs from the replacement inventory",
        ));
    }
    Ok(())
}

fn rows(last: &str, stage: u8) -> Vec<&'static str> {
    let end = ROWS
        .iter()
        .position(|(row, _)| *row == last)
        .map_or(ROWS.len(), |index| index + 1);
    ROWS.iter()
        .take(end)
        .filter(|(_, since)| *since <= stage)
        .map(|(row, _)| *row)
        .collect()
}

fn control(copy: &Path, request: &Request, rows: &[&str]) -> Result<(), Failure> {
    let checked = check(copy, request, rows)?;
    if checked.status == Some(0) {
        return Ok(());
    }
    Err(Failure::tool(format!(
        "infrastructure: the unmodified run failed at row {}",
        checked.row()
    )))
}

fn check(copy: &Path, request: &Request, rows: &[&str]) -> Result<Checked, Failure> {
    let output = repo::output(repo::child(copy.join("scripts/check"), copy).args(rows))?;
    let checked = Checked {
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    print!("{}", checked.stdout);
    eprint!("{}", checked.stderr);
    if request
        .case
        .edits
        .iter()
        .any(|edit| matches!(edit, Edit::Budget))
    {
        unchanged_authority(copy)?;
    }
    Ok(checked)
}

fn unchanged_authority(copy: &Path) -> Result<(), Failure> {
    let mut args = vec!["diff", "--quiet", "HEAD", "--"];
    args.extend(AUTHORITY);
    repo::git(copy, &args).map(drop)
}

fn expected(case: &Case, changes: &Changes, checked: &Checked) -> bool {
    let line = changes.line.to_string();
    checked.status == Some(case.status)
        && checked.row() == case.row
        && case.cause.is_none_or(|cause| checked.cause() == cause)
        && case
            .findings
            .iter()
            .all(|finding| checked.holds(&finding.replace("{line}", &line)))
}

fn judge(case: &Case, changes: &Changes, checked: &Checked) -> Result<Observed, Failure> {
    let row = checked.row().to_string();
    if expected(case, changes, checked) {
        return Ok(Observed {
            verdict: Verdict::Rejected,
            row,
            status: case.status,
        });
    }
    let status = checked
        .status
        .ok_or_else(|| Failure::tool("infrastructure: a signal ended the run"))?;
    let last_line = checked.cause();
    if status == 2 || last_line == "timeout" || last_line == "infrastructure" {
        return Err(Failure::tool(format!("not run: {last_line}")));
    }
    let verdict = if status == 0 {
        Verdict::Passed
    } else {
        Verdict::Elsewhere
    };
    Ok(Observed {
        verdict,
        row,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inventory_path_absent_from_the_commit_is_refused() {
        check_missing_path();
    }

    fn check_missing_path() {
        let scratch = crate::fixture::Scratch::new();
        scratch.write("kept", "x");
        repo::commit(scratch.path()).unwrap();
        let inventory = inventory::Inventory {
            paths: ["kept", "missing"].map(str::to_owned).into(),
            before_clearance: true,
        };
        assert!(same_inventory(scratch.path(), &inventory).is_err());
    }
}
