use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::digest::Digest;

use super::artifacts::{identity, lookup_env};
use super::output::{Build, listed_tests, outcome};
use super::package::{Package, library_path};
use super::record::Invocation;
use super::reference;
use super::replay::{Files, redirect};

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
    let path = library_path(&build, Path::new("/t"), Path::new("/pin/lib"), None).unwrap();
    let expected = ["/t/debug/build/a/out", "/t/debug", "/pin/lib"];
    let mut paths = expected.map(PathBuf::from).to_vec();
    paths.extend(platform::artifact::dynamic_library_fallback_dirs());
    assert_eq!(path, paths);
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
    super::write_script(&script, "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--list\" ]; then printf 'flaky: test\\n'; exit 0; fi\ndone\ncount_file=\"$(dirname \"$0\")/count\"\ncount=0\n[ -f \"$count_file\" ] && count=$(cat \"$count_file\")\ncount=$((count + 1))\nprintf %s \"$count\" > \"$count_file\"\nif [ \"$count\" -eq 1 ]; then echo 'test flaky ... FAILED'; exit 101; fi\necho 'test flaky ... ok'\nexit 0\n").unwrap();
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

#[test]
fn copied_uplifted_executables_and_dylibs_redirect_to_replayed_outputs() {
    assert_copied_uplifted_executables_and_dylibs_redirect_to_replayed_outputs();
}

fn unit_invocation(
    cwd: &Path,
    out_dir: &Path,
    crate_name: &str,
    env: &[(&str, &str)],
) -> Invocation {
    Invocation {
        script: None,
        args: vec![
            "--crate-name".into(),
            crate_name.into(),
            "--out-dir".into(),
            out_dir.as_os_str().to_owned(),
        ],
        env: env
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect(),
        cwd: cwd.to_path_buf(),
    }
}

fn assert_copied_uplifted_executables_and_dylibs_redirect_to_replayed_outputs() {
    let scratch = crate::fixture::Scratch::new();
    let pkg = scratch.path().join("pkg");
    scratch.write("pkg/Cargo.toml", MANIFEST);
    scratch.write("target/debug/deps/liba_b-1.so", "ref-dylib");
    scratch.write("target/debug/deps/tool-2", "ref-tool");
    scratch.write("target/debug/deps/it-3", "ref-it");
    scratch.write("replay/0/liba_b-1.so", "product-dylib");
    scratch.write("replay/1/tool-2", "product-tool");
    scratch.write("replay/2/it-3", "product-it");
    let uplifted_dylib = scratch.path().join("target/debug/liba_b.so");
    let uplifted_tool = scratch.path().join("target/debug/tool");
    std::fs::copy(
        scratch.path().join("target/debug/deps/liba_b-1.so"),
        &uplifted_dylib,
    )
    .unwrap();
    std::fs::copy(
        scratch.path().join("target/debug/deps/tool-2"),
        &uplifted_tool,
    )
    .unwrap();
    assert_ne!(
        identity(&uplifted_tool),
        identity(&scratch.path().join("target/debug/deps/tool-2"))
    );
    let deps = scratch.path().join("target/debug/deps");
    let dir = pkg.display().to_string();
    let mut files = Files::new(BTreeSet::from([deps.clone()]));
    files
        .record(
            &unit_invocation(&pkg, &deps, "a_b", &[("CARGO_MANIFEST_DIR", &dir)]),
            scratch.path().join("replay/0"),
        )
        .unwrap();
    files
        .record(
            &unit_invocation(
                &pkg,
                &deps,
                "tool",
                &[("CARGO_MANIFEST_DIR", &dir), ("CARGO_BIN_NAME", "tool")],
            ),
            scratch.path().join("replay/1"),
        )
        .unwrap();
    files
        .record(
            &unit_invocation(&pkg, &deps, "it", &[("CARGO_MANIFEST_DIR", &dir)]),
            scratch.path().join("replay/2"),
        )
        .unwrap();
    let mapped = lookup_env(
        &files.artifacts,
        OsStr::new("CARGO_BIN_EXE_tool"),
        uplifted_tool.as_os_str(),
        Some(&pkg),
    )
    .unwrap();
    assert_eq!(mapped, &scratch.path().join("replay/1/tool-2"));
    let manifest_path = pkg.join("Cargo.toml").display().to_string();
    let messages = format!(
        "{{\"reason\":\"compiler-artifact\",\"package_id\":\"a\",\"manifest_path\":\"{manifest_path}\",\"target\":{{\"name\":\"a_b\",\"kind\":[\"dylib\"],\"crate_types\":[\"dylib\"]}},\"profile\":{{\"test\":false}},\"filenames\":[\"{}\"]}}\n\
         {{\"reason\":\"compiler-artifact\",\"package_id\":\"a\",\"manifest_path\":\"{manifest_path}\",\"target\":{{\"name\":\"tool\",\"kind\":[\"bin\"]}},\"profile\":{{\"test\":false}},\"executable\":\"{}\"}}\n\
         {{\"reason\":\"compiler-artifact\",\"package_id\":\"a\",\"manifest_path\":\"{manifest_path}\",\"target\":{{\"name\":\"it\",\"kind\":[\"test\"]}},\"profile\":{{\"test\":true}},\"executable\":\"{}\"}}",
        uplifted_dylib.display(),
        uplifted_tool.display(),
        deps.join("it-3").display()
    );
    let mut build = Build::parse(&messages).unwrap();
    redirect(&files, &mut build).unwrap();
    assert_eq!(
        build.executables[0].path,
        scratch.path().join("replay/1/tool-2").display().to_string()
    );
    assert!(
        build
            .dylib_files
            .contains(&scratch.path().join("replay/0/liba_b-1.so"))
    );
    let opened = Package::open(pkg).unwrap();
    let env = variables(opened.test_env(&build, &build.executables[1]));
    assert_eq!(
        env["CARGO_BIN_EXE_tool"],
        scratch.path().join("replay/1/tool-2").display().to_string()
    );
}
