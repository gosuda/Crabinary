//! Bind the adapter's B5 records to the compiler that builds it (D38).

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    if !cfg!(feature = "reference") {
        return Ok(());
    }
    println!("cargo:rerun-if-env-changed=RUSTC");
    let compiler = PathBuf::from(env::var_os("RUSTC").ok_or("RUSTC is not set")?);
    println!("cargo:rerun-if-changed={}", compiler.display());
    let output = Command::new(&compiler).arg("-vV").output()?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!("{} -vV gave no valid identity", compiler.display()).into());
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?);
    std::fs::write(out.join("rustc-vV"), output.stdout)?;
    Ok(())
}
