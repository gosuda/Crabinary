use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

use super::{role, scratch, toolchain_rustc};

const TARGETS: &[&[&str]] = &[
    &[],
    &["-Ctarget-cpu=x86-64"],
    &["-Ctarget-cpu=x86-64-v2"],
    &["-Ctarget-cpu=x86-64-v3"],
    &["-Ctarget-feature=+avx2"],
    &["-Ctarget-feature=+fxsr"],
    &["-Ctarget-feature=-fxsr"],
    &["-Ctarget-feature=-fxsr", "-Ctarget-feature=+fxsr"],
    &["-Ctarget-feature=+fxsr", "-Ctarget-feature=-fxsr"],
    &["-Ctarget-cpu=native"],
];

const LISTINGS: &[&[&str]] = &[
    &["--print", "target-cpus"],
    &["--print", "target-features"],
    &["-Ctarget-cpu=help"],
    &["-Ctarget-feature=help"],
];

fn invoke(
    mut compiler: Command,
    root: &Path,
    target: &[&str],
    args: &[&str],
) -> io::Result<Output> {
    compiler
        .current_dir(root)
        .args(["--edition=2024", "-Cpanic=abort"])
        .args(target)
        .args(args)
        .output()
}

fn compare_queries() -> io::Result<()> {
    let dir = scratch::directory("feature-queries")?;
    let root = dir.as_path();
    for &target in TARGETS {
        let query = &["--print", "cfg"];
        let pin = invoke(Command::new(toolchain_rustc()), root, target, query)?;
        let actual = invoke(role(root), root, target, query)?;
        assert!(pin.status.success(), "{target:?}: {pin:?}");
        assert_eq!(actual.status, pin.status, "{target:?}: {actual:?}");
        assert_eq!(
            actual.stdout, pin.stdout,
            "{target:?}: {actual:?} vs {pin:?}"
        );
    }
    Ok(())
}

/// Every compiler-role cfg query must match the pin, including implied features.
/// Dropping fxsr from the default target changes the printed set.
#[test]
fn target_feature_queries_match_the_pin() -> io::Result<()> {
    compare_queries()
}

fn compare_listings() -> io::Result<()> {
    let dir = scratch::directory("feature-listings")?;
    let root = dir.as_path();
    for &target in TARGETS {
        for &listing in LISTINGS {
            compare_listing(root, target, listing)?;
        }
    }
    Ok(())
}

fn compare_listing(root: &Path, target: &[&str], listing: &[&str]) -> io::Result<()> {
    let pin = invoke(Command::new(toolchain_rustc()), root, target, listing)?;
    let actual = invoke(role(root), root, target, listing)?;
    if target.is_empty() {
        assert!(pin.status.success(), "{target:?} {listing:?}: {pin:?}");
    }
    if pin.status.success() {
        assert!(!pin.stdout.is_empty(), "{target:?} {listing:?}: {pin:?}");
    } else {
        assert!(
            !actual.status.success(),
            "{target:?} {listing:?}: {actual:?} vs {pin:?}"
        );
    }
    assert_eq!(
        actual.status, pin.status,
        "{target:?} {listing:?}: {actual:?}"
    );
    assert_eq!(
        actual.stdout, pin.stdout,
        "{target:?} {listing:?}: {actual:?} vs {pin:?}"
    );
    assert_eq!(
        actual.stderr, pin.stderr,
        "{target:?} {listing:?}: {actual:?} vs {pin:?}"
    );
    Ok(())
}

/// Every target listing must match the pin exactly and be nonempty where successful;
/// combined listings may be rejected by the pin and must still match exactly.
#[test]
fn target_listings_match_the_pin() -> io::Result<()> {
    compare_listings()
}

fn accepts(compiler: Command, root: &Path, target: &[&str]) -> io::Result<bool> {
    let args = &[
        "--crate-type=lib",
        "--emit=metadata",
        "--color=never",
        "unit.rs",
    ];
    let output = invoke(compiler, root, target, args)?;
    if output.status.success() {
        let metadata = root.join("libunit.rmeta");
        assert!(metadata.metadata()?.len() > 0);
        fs::remove_file(metadata)?;
        return Ok(true);
    }
    assert_eq!(output.status.code(), Some(1), "{target:?}: {output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| line == "error: feature branch selected"),
        "{target:?}: {output:?}"
    );
    Ok(false)
}

fn compare_branches(root: &Path, target: &[&str], feature: &str) -> io::Result<()> {
    let predicate = format!(r#"target_feature = "{feature}""#);
    let mut accepted = 0;
    for condition in [&predicate, &format!("not({predicate})")] {
        let source = format!("#[cfg({condition})]\ncompile_error!(\"feature branch selected\");\n");
        fs::write(root.join("unit.rs"), source)?;
        let pin = accepts(Command::new(toolchain_rustc()), root, target)?;
        accepted += usize::from(pin);
        assert_eq!(
            accepts(role(root), root, target)?,
            pin,
            "{target:?}: {condition}"
        );
    }
    assert_eq!(accepted, 1, "{target:?}: {feature}");
    Ok(())
}

fn compare_expansion() -> io::Result<()> {
    let dir = scratch::directory("feature-expansion")?;
    for &target in TARGETS {
        compare_branches(dir.as_path(), target, "fxsr")?;
    }
    for cpu in ["x86-64-v2", "x86-64-v3"] {
        compare_branches(dir.as_path(), &[&format!("-Ctarget-cpu={cpu}")], "avx2")?;
    }
    Ok(())
}

/// Each complementary pair must yield the pin's acceptance and compile error.
/// Fixing only the printed cfg still accepts a forbidden fxsr branch in the role.
#[test]
fn metadata_checks_select_the_same_feature_branches_as_the_pin() -> io::Result<()> {
    compare_expansion()
}
