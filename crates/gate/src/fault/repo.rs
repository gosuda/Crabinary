//! Git and child processes, free of the caller's repository environment.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use crate::failure::Failure;

/// A command in `dir` without inherited `GIT_*` variables or a shared target directory.
pub(super) fn child(program: impl AsRef<std::ffi::OsStr>, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(dir);
    let inherited = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| name.to_string_lossy().starts_with("GIT_"));
    for name in inherited {
        command.env_remove(name);
    }
    command.env_remove("CARGO_TARGET_DIR");
    command.env_remove("GITHUB_EVENT_NAME");
    command
        .env("GIT_CONFIG_GLOBAL", platform::fs::null_device())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

pub(super) fn output(command: &mut Command) -> Result<Output, Failure> {
    command
        .output()
        .map_err(|error| Failure::tool(format!("infrastructure: {command:?}: {error}")))
}

fn success(command: &mut Command) -> Result<Vec<u8>, Failure> {
    let output = output(command)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(Failure::tool(format!(
        "infrastructure: {command:?}: {}",
        stderr.trim()
    )))
}

/// The NUL-separated paths of one `git` listing of the checkout.
pub(super) fn list(root: &Path, args: &[&str]) -> Result<BTreeSet<String>, Failure> {
    let mut command = child("git", root);
    let excludes = format!(
        "core.excludesFile={}",
        platform::fs::null_device().display()
    );
    command.args(["-c", excludes.as_str()]).args(args);
    let bytes = success(&mut command)?;
    Ok(bytes
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// `git` in the disposable repository, which reads no user or system configuration.
pub(super) fn git(copy: &Path, args: &[&str]) -> Result<String, Failure> {
    let mut command = child("git", copy);
    command
        .args(args)
        .env("GIT_CONFIG_GLOBAL", platform::fs::null_device())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "gate")
        .env("GIT_AUTHOR_EMAIL", "gate@invalid")
        .env("GIT_COMMITTER_NAME", "gate")
        .env("GIT_COMMITTER_EMAIL", "gate@invalid");
    let bytes = success(&mut command)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Commits the unmodified copy once and points `origin/main` at that commit.
pub(super) fn commit(copy: &Path) -> Result<(), Failure> {
    git(copy, &["init", "-q"])?;
    git(copy, &["add", "-A", "-f"])?;
    git(copy, &["commit", "-q", "-m", "unmodified copy"])?;
    git(copy, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    Ok(())
}

pub(super) fn tracked(copy: &Path) -> Result<BTreeSet<String>, Failure> {
    list(copy, &["ls-files", "-z"])
}

pub(super) fn relock(copy: &Path) -> Result<(), Failure> {
    success(child("cargo", copy).args(["generate-lockfile", "--offline"])).map(drop)
}

/// True when the repository holds one commit and the working tree holds each defect.
pub(super) fn only_in_working_tree(copy: &Path, changed: &[String]) -> Result<bool, Failure> {
    let commits = git(copy, &["rev-list", "--all", "--count"])?;
    let diff = git(
        copy,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--merge-base",
            "origin/main",
        ],
    )?;
    let seen = |path: &String| {
        diff.lines().any(|line| {
            line.strip_prefix(path.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    Ok(commits.trim() == "1" && changed.iter().all(seen))
}
