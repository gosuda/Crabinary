//! Whether or not a binary defines a local function, the compiler role must link
//! and run an entry point supplied by the same rlib as the pinned compiler.
//! Without allocator shims the root with no local definition fails to link;
//! the exported function supplies the contrasting control.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use super::{role, scratch, toolchain_rustc};

const OPTIONS: [&str; 3] = ["--edition=2024", "-Cpanic=abort", "-Cembed-bitcode=yes"];

fn build_dependency(root: &Path) -> io::Result<()> {
    fs::write(
        root.join("delegated.rs"),
        r#"#[unsafe(no_mangle)] pub extern "C" fn main() -> i32 { println!("value={}",std::hint::black_box(42));0 }"#,
    )?;
    let status = Command::new(toolchain_rustc())
        .current_dir(root)
        .args(OPTIONS)
        .args(["--crate-type=rlib", "delegated.rs"])
        .status()?;
    assert!(status.success(), "dependency compilation: {status}");
    Ok(())
}

fn link_and_run(root: &Path, mut compiler: Command, destination: &str) -> io::Result<Vec<u8>> {
    let status = compiler
        .current_dir(root)
        .args(OPTIONS)
        .args([
            "--crate-type=bin",
            "--extern",
            "delegated=libdelegated.rlib",
            "--emit=link",
            "-Ccodegen-units=1",
            "root.rs",
            "-o",
            destination,
        ])
        .status()?;
    assert!(status.success(), "linking {destination}: {status}");
    let output = Command::new(root.join(destination))
        .current_dir(root)
        .output()?;
    assert!(output.status.success(), "running {destination}: {output:?}");
    assert!(!output.stdout.is_empty(), "no output from {destination}");
    Ok(output.stdout)
}

fn compare_delegated_entry() -> io::Result<()> {
    let scratch = scratch::directory("adapter-entry-dependency")?;
    let root = scratch.as_path();
    build_dependency(root)?;
    for (case, item) in [
        (
            "local",
            "#[unsafe(no_mangle)] pub fn exported() -> i32 { 7 }",
        ),
        ("empty", ""),
    ] {
        fs::write(
            root.join("root.rs"),
            format!("#![no_main]\nextern crate delegated;\n{item}"),
        )?;
        let expected = link_and_run(
            root,
            Command::new(toolchain_rustc()),
            &format!("pin-{case}"),
        )?;
        let actual = link_and_run(root, role(root), &format!("role-{case}"))?;
        assert_eq!(actual, expected, "delegated entry with {case} root");
    }
    Ok(())
}

#[test]
fn dependency_entry_runs_with_and_without_local_definitions() -> io::Result<()> {
    compare_delegated_entry()
}
