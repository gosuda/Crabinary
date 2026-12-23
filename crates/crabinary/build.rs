//! Generates `$OUT_DIR/binding.rs`: the pin digest and the expected binding of
//! each capability (D38). It reads no grant table.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::digest::Digest;
use receipt::keys::Pin;

#[path = "src/binding_inputs.rs"]
mod binding_inputs;

const TOOLCHAIN: &str = "toolchains/1.100.1-x86_64-unknown-linux-gnu";
const CORPUS: &str = "../gate/corpus";

fn variable(name: &str) -> Result<PathBuf, String> {
    let value = std::env::var_os(name).ok_or_else(|| format!("{name} is not set"))?;
    Ok(value.into())
}

fn toolchain() -> Result<PathBuf, String> {
    let home = match variable("RUSTUP_HOME") {
        Ok(home) => home,
        Err(_) => variable("HOME")?.join(".rustup"),
    };
    Ok(home.join(TOOLCHAIN))
}

/// The pin digest: the SHA-256 of the output of `PIN/bin/rustc -vV`.
fn pin_digest() -> Result<Digest, String> {
    let rustc = toolchain()?.join("bin/rustc");
    let output = Command::new(&rustc)
        .arg("-vV")
        .output()
        .map_err(|error| format!("{}: {error}", rustc.display()))?;
    if !output.status.success() {
        return Err(format!("{}: {}", rustc.display(), output.status));
    }
    Ok(Digest::of(&output.stdout))
}

fn source(pin: Digest, inputs: &binding_inputs::Inputs) -> Result<String, std::fmt::Error> {
    let mut source = String::new();
    writeln!(source, "const PIN_DIGEST: &str = \"{}\";", pin.to_hex())?;
    let corpus = inputs.corpus.as_ref().map(Digest::to_hex);
    writeln!(source, "#[cfg(test)]")?;
    writeln!(source, "const CORPUS_DIGEST: Option<&str> = {corpus:?};")?;
    writeln!(source, "const EXPECTED: &[(&str, &str, bool)] = &[")?;
    for row in &inputs.rows {
        writeln!(source, "    {row:?},")?;
    }
    writeln!(source, "];")?;
    Ok(source)
}

fn main() -> Result<(), String> {
    for name in [
        "manifest.json",
        "population",
        "epochs.json",
        "stage_versions.json",
    ] {
        println!("cargo:rerun-if-changed={CORPUS}/{name}");
    }
    println!("cargo:rerun-if-env-changed=RUSTUP_HOME");
    println!("cargo:rerun-if-env-changed=HOME");
    let pin = pin_digest()?;
    let inputs = binding_inputs::read(Path::new(CORPUS), Pin::new(pin))?;
    let source = source(pin, &inputs).map_err(|error| error.to_string())?;
    let target = variable("OUT_DIR")?.join("binding.rs");
    std::fs::write(&target, source).map_err(|error| format!("{}: {error}", target.display()))
}
