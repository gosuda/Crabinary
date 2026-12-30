mod limits;
mod repository;
mod rules;
mod stringify;

use std::path::Path;
use std::process::Command;

use super::scan;
use crate::fixture::Scratch;

const CONSTRAINTS: &str = "\
## Floor

| Rule | Requirement |
|---|---|
| Unsafe code | Listed paths only. |
| Tests | No silent drop. |
| Module size | 400 lines. No exception. |

## Exceptions

| Rule | Path | Owner | Reason | Expiry |
|---|---|---|---|---|
";

fn scrub_git_env(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(&key);
        }
    }
}

/// A repository whose `origin/main` holds only the two documents and the stage.
struct Repo(Scratch);

impl Repo {
    fn new() -> Repo {
        let repo = Repo(Scratch::new());
        repo.write("CONSTRAINTS.md", CONSTRAINTS);
        repo.write("SPEC.md", "# Specification\n");
        repo.write("crates/gate/stage", "S0");
        repo.git(&["init", "-q"]);
        repo.commit();
        repo
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, name: &str, text: &str) {
        self.0.write(name, text);
    }

    fn row(&self, rule: &str, path: &str, expiry: &str) {
        let row = format!("| {rule} | `{path}` | owner | reason | {expiry} [Tony Hoare] |\n");
        self.write("CONSTRAINTS.md", &format!("{CONSTRAINTS}{row}"));
    }

    fn git(&self, args: &[&str]) {
        let mut command = Command::new("git");
        scrub_git_env(&mut command);
        let status = command
            .env("GIT_CONFIG_GLOBAL", platform::fs::null_device())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("-C")
            .arg(self.path())
            .args(["-c", "user.name=gate", "-c", "user.email=gate@invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                &format!("core.hooksPath={}", platform::fs::null_device().display()),
                "-c",
                &format!(
                    "core.excludesFile={}",
                    platform::fs::null_device().display()
                ),
            ])
            .args(args)
            .status();
        assert!(status.is_ok_and(|s| s.success()), "git {args:?}");
    }

    /// Commits the working tree and moves `origin/main` to it.
    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    /// The `rule: path` of each finding.
    fn findings(&self) -> Vec<(&'static str, String)> {
        match scan(self.path()) {
            Ok(report) => report
                .findings
                .into_iter()
                .map(|f| (f.rule, f.path))
                .collect(),
            Err(failure) => vec![("tool-error", failure.message)],
        }
    }

    fn clean(&self) {
        assert_eq!(self.findings(), Vec::new());
    }

    fn rejects(&self, rule: &str, path: &str) {
        let findings = self.findings();
        let found = findings.iter().any(|(r, p)| *r == rule && p == path);
        assert!(found, "{rule} at {path}: {findings:?}");
    }

    fn tool_error(&self, part: &str) {
        let message = scan(self.path()).err().map(|f| (f.code, f.message));
        assert!(
            message
                .as_ref()
                .is_some_and(|(code, m)| *code == 2 && m.contains(part)),
            "{message:?}"
        );
    }
}

#[test]
fn an_empty_root_is_a_tool_error() {
    rules::empty_root();
}

#[test]
fn each_seeded_violation_names_rule_and_path() {
    rules::seeded();
}

#[test]
fn permitted_forms_pass() {
    rules::permitted();
}

#[test]
fn safety_comments_and_listed_attributes() {
    rules::listed_paths();
}

#[test]
fn invalid_exception_rows_fail() {
    rules::invalid_rows();
}

#[test]
fn final_exit_gate_passes_only_after_the_record() {
    repository::final_gate();
}

#[test]
fn module_and_proof_limits() {
    limits::sizes();
}

#[test]
fn machine_limits() {
    limits::machines();
}

#[test]
fn cyclomatic_limit() {
    limits::cyclomatic();
}

#[test]
fn an_unparseable_body_is_a_tool_error() {
    limits::unparseable();
}

#[test]
fn a_changed_source_raises_its_stage_version() {
    repository::versions();
}

#[test]
fn a_lowered_version_fails() {
    repository::lowered_version();
}

#[test]
fn semver_prerelease_order_follows_semver_2() {
    repository::prerelease_order();
}

#[test]
fn invalid_semver_versions_are_tool_errors() {
    repository::invalid_versions();
}

#[test]
fn measurement_entries_are_complete_and_stay() {
    repository::measurements();
}

#[test]
fn sloplint_report_findings_and_skips() {
    repository::sloplint();
}

#[test]
fn test_only_elements_exempt_nothing_after_them() {
    rules::narrow_test_code();
}

#[test]
fn a_nested_inner_attribute_exempts_its_module_only() {
    rules::nested_inner_cfg_test();
}

#[test]
fn a_test_module_resolves_below_its_inline_modules() {
    rules::test_module_in_inline_module();
}

#[test]
fn test_only_items_are_exempt_to_their_end() {
    rules::whole_test_items();
}

#[test]
fn a_symlinked_source_is_a_tool_error() {
    rules::symlinked_source();
}

#[test]
fn stringify_arguments_do_not_trigger_word_or_path_rules() {
    stringify::permitted_examples();
}

#[test]
fn real_and_shadowed_stringify_violations_still_fail() {
    stringify::rejected_cases();
}
