use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::digest::Digest;

use super::output::{Build, listed_tests, outcome};
use super::package::{Package, library_path};
use super::reference;

const MESSAGES: &str = r#"{"reason":"build-script-executed","package_id":"a","linked_paths":["native=/t/debug/build/a/out","native=/usr/lib"],"env":[["KEY","value"],["OUT_DIR","/t/out"]]}
{"reason":"build-script-executed","package_id":"b","linked_paths":[],"env":[["OTHER","x"]]}
{"reason":"compiler-artifact","package_id":"a","target":{"name":"tool","kind":["bin"]},"profile":{"test":false},"executable":"/t/debug/tool"}
{"reason":"compiler-artifact","package_id":"a","target":{"name":"it","kind":["test"]},"profile":{"test":true},"executable":"/t/debug/deps/it"}
{"reason":"compiler-artifact","package_id":"a","target":{"name":"a","kind":["lib"]},"profile":{"test":true},"executable":"/t/debug/deps/a"}
{"reason":"build-finished","success":true}"#;

const MANIFEST: &str = r#"[package]
name = "a-b"
version = "1.2.3-rc.1+meta"
authors = ["x", "y"]

[lib]
harness = false

[[test]]
name = "it"
harness = false

[[bench]]
name = "fast"
"#;

fn package(name: &str) -> (PathBuf, Package) {
    let root = std::env::temp_dir().join(format!("gate-corpus-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    let package = Package::open(root.clone()).unwrap();
    (root, package)
}

fn variables(env: Vec<(String, String)>) -> BTreeMap<String, String> {
    env.into_iter().collect()
}

#[test]
fn an_unknown_set_is_refused_before_the_manifest_is_read() {
    assert_an_unknown_set_is_refused_before_the_manifest_is_read();
}

fn assert_an_unknown_set_is_refused_before_the_manifest_is_read() {
    let failure = reference(Path::new("absent/manifest.json"), "ui").unwrap_err();
    assert_eq!(failure.code, 2);
    assert!(failure.message.contains("set ui "));
}

#[test]
fn a_terse_list_names_tests_and_benchmarks_in_order() {
    assert_a_terse_list_names_tests_and_benchmarks_in_order();
}

fn assert_a_terse_list_names_tests_and_benchmarks_in_order() {
    let listed = listed_tests("b::t: test\na: bench\n\n2 tests, 0 benchmarks\n");
    assert_eq!(listed.into_iter().collect::<Vec<_>>(), ["a", "b::t"]);
}

#[test]
fn an_outcome_follows_the_status_then_the_ignored_line() {
    assert_an_outcome_follows_the_status_then_the_ignored_line();
}

fn assert_an_outcome_follows_the_status_then_the_ignored_line() {
    assert_eq!(outcome("t", 101, "test t ... ignored"), "failed");
    assert_eq!(outcome("t", 0, "test t ... ignored, slow"), "ignored");
    assert_eq!(outcome("t", 0, "test t ... ok"), "passed");
}

#[test]
fn an_integration_test_gets_the_variables_of_its_own_package() {
    assert_an_integration_test_gets_the_variables_of_its_own_package();
}

fn assert_an_integration_test_gets_the_variables_of_its_own_package() {
    let (root, package) = package("env");
    let build = Build::parse(MESSAGES).unwrap();
    let test = &build.executables[1];
    let env = variables(package.test_env(&build, test));
    std::fs::remove_dir_all(&root).unwrap();

    assert_eq!(env["KEY"], "value");
    assert_eq!(env["CARGO_BIN_EXE_tool"], "/t/debug/tool");
    assert_eq!(env["CARGO_PKG_VERSION_PATCH"], "3");
    assert_eq!(env["CARGO_PKG_VERSION_PRE"], "rc.1");
    assert_eq!(env["CARGO_PKG_AUTHORS"], "x:y");
    assert!(!env.contains_key("OTHER") && !env.contains_key("OUT_DIR"));
}

#[test]
fn a_library_harness_gets_no_binary_variable() {
    assert_a_library_harness_gets_no_binary_variable();
}

fn assert_a_library_harness_gets_no_binary_variable() {
    let (root, package) = package("lib");
    let build = Build::parse(MESSAGES).unwrap();
    let env = variables(package.test_env(&build, &build.executables[2]));
    let own = package.own_harnesses();
    std::fs::remove_dir_all(&root).unwrap();

    assert!(!env.contains_key("CARGO_BIN_EXE_tool"));
    let expected = [("lib", "a_b".to_owned()), ("test", "it".to_owned())];
    assert_eq!(own.into_iter().collect::<Vec<_>>(), expected);
}

#[test]
fn the_library_path_drops_native_directories_outside_the_target() {
    assert_the_library_path_drops_native_directories_outside_the_target();
}

fn assert_the_library_path_drops_native_directories_outside_the_target() {
    let build = Build::parse(MESSAGES).unwrap();
    let path = library_path(&build, Path::new("/t"), Path::new("/pin/lib"), None);
    let expected = ["/t/debug/build/a/out", "/t/debug", "/pin/lib"];
    assert_eq!(path, expected.map(PathBuf::from));
}

#[test]
fn a_failed_listed_test_that_passes_on_one_unchanged_rerun_is_unstable() {
    assert_failed_listed_test_is_unstable();
}

fn assert_failed_listed_test_is_unstable() {
    let (scratch, executable) = counting_executable();
    let mut tests = Vec::new();
    let launch = || Command::new(&executable.path);
    super::run::listed(
        &executable,
        &launch,
        super::run::Attempts::Classified,
        &mut tests,
    )
    .unwrap();

    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0].outcome, "unstable");
    assert_eq!(tests[0].status, 101);
    assert_eq!(
        std::fs::read_to_string(scratch.path().join("count")).unwrap(),
        "2"
    );
}

#[test]
fn a_failed_custom_harness_that_passes_on_one_unchanged_rerun_is_unstable() {
    assert_failed_custom_harness_is_unstable();
}

fn assert_failed_custom_harness_is_unstable() {
    let (scratch, executable) = counting_executable();
    let test = super::run::whole(
        &executable,
        &mut Command::new(&executable.path),
        super::run::Attempts::Classified,
    )
    .unwrap();

    assert_eq!(test.outcome, "unstable");
    assert_eq!(test.status, 101);
    assert_eq!(
        std::fs::read_to_string(scratch.path().join("count")).unwrap(),
        "2"
    );
}

fn counting_executable() -> (crate::fixture::Scratch, super::output::Executable) {
    let scratch = crate::fixture::Scratch::new();
    let script = scratch.path().join("counting-test");
    scratch.write(
        "counting-test",
        "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--list\" ]; then printf 'flaky: test\\n'; exit 0; fi\ndone\ncount_file=\"$(dirname \"$0\")/count\"\ncount=0\n[ -f \"$count_file\" ] && count=$(cat \"$count_file\")\ncount=$((count + 1))\nprintf %s \"$count\" > \"$count_file\"\nif [ \"$count\" -eq 1 ]; then echo 'test flaky ... FAILED'; exit 101; fi\necho 'test flaky ... ok'\nexit 0\n",
    );
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let messages = format!(
        r#"{{"reason":"compiler-artifact","package_id":"a","target":{{"name":"counting","kind":["test"]}},"profile":{{"test":true}},"executable":"{}"}}"#,
        script.display()
    );
    let build = Build::parse(&messages).unwrap();
    let executable = build.executables.into_iter().next().unwrap();
    (scratch, executable)
}

#[test]
fn a_crate_with_its_own_cargo_configuration_is_refused() {
    assert_a_crate_with_its_own_cargo_configuration_is_refused();
}

fn assert_a_crate_with_its_own_cargo_configuration_is_refused() {
    let (root, _) = package("config");
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    std::fs::write(root.join(".cargo/config.toml"), "").unwrap();
    let opened = Package::open(root.clone());
    std::fs::remove_dir_all(&root).unwrap();
    assert!(opened.is_err());
}

#[test]
fn a_failed_case_is_excluded_and_the_journal_digest_recorded() {
    assert_a_failed_case_is_excluded_and_the_journal_digest_recorded();
}

fn assert_a_failed_case_is_excluded_and_the_journal_digest_recorded() {
    let mut document: crate::manifest::Document = sonic_rs::from_str(
        r#"{"cases":[{"id":"crates/a.crate","kind":"crate","path":"crates/a.crate",
        "digest":"0000000000000000000000000000000000000000000000000000000000000000",
        "capabilities":[],"exclusion":null,"lock":null,"lock_digest":null,"directives_digest":null}],
        "outcomes":null}"#,
    )
    .unwrap();
    let mut journal = super::Journal::default();
    journal.cases.insert(
        "crates/a.crate".to_owned(),
        super::run::CaseRun::unbuilt(101),
    );
    super::record(&mut document, &journal, Digest::of(b"journal"));

    assert_eq!(
        document.cases[0].exclusion,
        Some(crate::manifest::Exclusion::ReferenceFails)
    );
    assert_eq!(document.journals["crates"], Digest::of(b"journal"));
}
