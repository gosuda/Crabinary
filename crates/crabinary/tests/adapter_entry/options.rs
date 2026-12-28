use std::fs;
use std::io;
use std::path::Path;

use receipt::canonical;
use receipt::lane::GenerationLane;
use receipt::receipt::Receipt;
use receipt::snapshot::Saved;

use super::{role, scratch};

fn receipt_capability(receipts: &Path) -> io::Result<String> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(receipts)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            paths.push(path);
        }
    }
    let [path] = paths.as_slice() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "expected one unit receipt in {}, got {paths:?}",
                receipts.display()
            ),
        ));
    };
    let parsed: Receipt<Saved> =
        canonical::from_slice(&fs::read(path)?).map_err(io::Error::other)?;
    match parsed.generation() {
        Some(GenerationLane::ReferenceCode {
            capability: Some(capability),
            ..
        }) => Ok(String::from(capability.clone())),
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("expected a named ReferenceCode receipt, got {other:?}"),
        )),
    }
}

fn check_case(name: &str, options: &[&str], expected: &str) -> io::Result<()> {
    let label = format!("adapter-entry-options-{name}");
    let scratch = scratch::directory(&label)?;
    let root = scratch.as_path();
    fs::write(
        root.join("unit.rs"),
        "fn main() { println!(\"{}\", 7u32.wrapping_add(1)); }\n",
    )?;
    let receipts = root.join("crabinary/receipts");
    fs::create_dir_all(&receipts)?;
    let program = root.join("program");
    let status = role(root)
        .args([
            "--crate-name",
            "options_case",
            "--edition=2024",
            "--crate-type=bin",
            "-Cpanic=abort",
            "-Ccodegen-units=1",
        ])
        .args(options)
        .args(["--emit=link", "-o"])
        .arg(&program)
        .arg("unit.rs")
        .env("CRABINARY_RECEIPTS", &receipts)
        .env("CARGO_PKG_NAME", "options_case")
        .env("CARGO_PKG_VERSION", "0.1.0")
        .env("CARGO_MANIFEST_DIR", root)
        .status()?;
    assert!(status.success(), "compiler role failed with {status}");
    assert!(program.is_file(), "linked program missing");
    assert_eq!(receipt_capability(&receipts)?, expected, "{name} receipt");
    Ok(())
}

#[test]
fn explicit_fat_lto_receipt_names_generate_lto() -> io::Result<()> {
    check_case("lto", &["-Clto=fat", "-Cembed-bitcode=yes"], "generate.lto")
}

#[test]
fn explicit_coverage_receipt_names_generate_coverage() -> io::Result<()> {
    check_case("coverage", &["-Cinstrument-coverage"], "generate.coverage")
}

#[test]
fn plain_build_receipt_names_no_session_option() -> io::Result<()> {
    check_case("control", &[], "generate.core")
}
