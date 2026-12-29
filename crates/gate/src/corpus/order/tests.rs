use std::ffi::OsString;

use super::dependency_order;
use crate::corpus::artifacts::identity;
use crate::corpus::record::Invocation;
use crate::fixture::Scratch;

fn invocation(scratch: &Scratch, name: &str, args: &[&str], env: &[(&str, &str)]) -> Invocation {
    let out = scratch.path().join(name).display().to_string();
    let mut all = vec!["--crate-name", name, "--out-dir", out.as_str()];
    all.extend(args);
    Invocation {
        script: None,
        args: all.into_iter().map(OsString::from).collect(),
        env: env
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect(),
        cwd: scratch.path().to_path_buf(),
    }
}

fn names(ordered: &[Invocation]) -> Vec<String> {
    ordered
        .iter()
        .map(|unit| {
            unit.value("--crate-name")
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn a_binary_is_replayed_before_the_test_that_reads_its_uplifted_path() {
    check_a_binary_is_replayed_before_the_test_that_reads_its_uplifted_path();
}

fn check_a_binary_is_replayed_before_the_test_that_reads_its_uplifted_path() {
    let scratch = Scratch::new();
    scratch.write("bin/bin", "binary");
    scratch.write("lib/liblib.rlib", "library");
    let uplifted = scratch.path().join("uplifted");
    std::fs::hard_link(scratch.path().join("bin/bin"), &uplifted).unwrap();
    let uplifted = uplifted.display().to_string();
    let external = format!("lib={}", scratch.path().join("lib/liblib.rlib").display());
    let recorded = vec![
        invocation(&scratch, "it", &[], &[("CARGO_BIN_EXE_bin", &uplifted)]),
        invocation(&scratch, "bin", &["--extern", &external], &[]),
        invocation(&scratch, "lib", &[], &[]),
    ];
    std::fs::create_dir_all(scratch.path().join("it")).unwrap();
    let ordered = dependency_order(recorded).unwrap();
    assert_eq!(names(&ordered), ["lib", "bin", "it"]);
}

#[test]
fn a_copied_binary_is_replayed_before_the_test_that_reads_its_uplifted_path() {
    check_a_copied_binary_is_replayed_before_the_test_that_reads_its_uplifted_path();
}

fn check_a_copied_binary_is_replayed_before_the_test_that_reads_its_uplifted_path() {
    let scratch = Scratch::new();
    scratch.write("bin/bin", "copied-binary-bytes");
    scratch.write("lib/liblib.rlib", "library");
    let source = scratch.path().join("bin/bin");
    let uplifted = scratch.path().join("uplifted-copy");
    std::fs::copy(&source, &uplifted).unwrap();
    assert_ne!(identity(&source), identity(&uplifted));
    let uplifted = uplifted.display().to_string();
    let external = format!("lib={}", scratch.path().join("lib/liblib.rlib").display());
    let recorded = vec![
        invocation(&scratch, "it", &[], &[("CARGO_BIN_EXE_bin", &uplifted)]),
        invocation(&scratch, "bin", &["--extern", &external], &[]),
        invocation(&scratch, "lib", &[], &[]),
    ];
    std::fs::create_dir_all(scratch.path().join("it")).unwrap();
    let ordered = dependency_order(recorded).unwrap();
    assert_eq!(names(&ordered), ["lib", "bin", "it"]);
}

#[test]
fn identical_copied_binaries_disambiguate_by_binary_target_name() {
    check_identical_copied_binaries_disambiguate_by_binary_target_name();
}

fn check_identical_copied_binaries_disambiguate_by_binary_target_name() {
    let scratch = Scratch::new();
    scratch.write("alpha/alpha", "identical-binary");
    scratch.write("beta/beta", "identical-binary");
    let uplifted_beta = scratch.path().join("uplifted-beta");
    std::fs::copy(scratch.path().join("beta/beta"), &uplifted_beta).unwrap();
    let uplifted_beta = uplifted_beta.display().to_string();
    let recorded = vec![
        invocation(
            &scratch,
            "it",
            &["--test"],
            &[("CARGO_BIN_EXE_beta", &uplifted_beta)],
        ),
        invocation(&scratch, "beta", &[], &[("CARGO_BIN_NAME", "beta")]),
        invocation(&scratch, "alpha", &[], &[("CARGO_BIN_NAME", "alpha")]),
    ];
    std::fs::create_dir_all(scratch.path().join("it")).unwrap();
    let ordered = dependency_order(recorded).unwrap();
    assert_eq!(names(&ordered), ["beta", "it", "alpha"]);
}
