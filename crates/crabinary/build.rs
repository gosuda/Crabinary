//! Generates `$OUT_DIR/binding.rs`: the pin digest and the expected binding of
//! each capability (D38). It reads no grant table.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::digest::Digest;
use receipt::keys::Pin;

#[path = "src/binding_inputs.rs"]
mod binding_inputs;

const CORPUS: &str = "../gate/corpus";

fn variable(name: &str) -> Result<PathBuf, String> {
    let value = std::env::var_os(name).ok_or_else(|| format!("{name} is not set"))?;
    Ok(value.into())
}

fn toolchain() -> Result<PathBuf, String> {
    let home =
        platform::host::rustup_home().ok_or_else(|| "rustup home is unavailable".to_owned())?;
    Ok(platform::host::pin_in(home))
}

/// The pin digest: the SHA-256 of the output of `PIN/bin/rustc -vV`.
fn pin_digest() -> Result<Digest, String> {
    let rustc = platform::artifact::toolchain_executable(&toolchain()?, "rustc");
    let output = Command::new(&rustc)
        .arg("-vV")
        .output()
        .map_err(|error| format!("{}: {error}", rustc.display()))?;
    if !output.status.success() {
        return Err(format!("{}: {}", rustc.display(), output.status));
    }
    Ok(Digest::of(&output.stdout))
}

fn adapter() -> Result<(PathBuf, String, Vec<u8>), String> {
    let path = variable("CRABINARY_ADAPTER_PATH")?;
    let mut sha256_os = path.clone().into_os_string();
    sha256_os.push(".sha256");
    let sha256_path = PathBuf::from(sha256_os);
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rerun-if-changed={}", sha256_path.display());
    let contents = fs::read_to_string(&sha256_path)
        .map_err(|error| format!("{}: {error}", sha256_path.display()))?;
    let expected = contents.split_whitespace().next().unwrap_or("");
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(format!(
            "{}: expected 64 lowercase hex digits",
            sha256_path.display()
        ));
    }
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let digest = Digest::of(&bytes).to_hex();
    if digest != expected {
        return Err(format!(
            "{}: digest mismatch: expected {expected}, computed {digest}",
            path.display()
        ));
    }
    Ok((path, expected.to_string(), bytes))
}

fn generator_version() -> Result<String, String> {
    let path = Path::new("../gate/corpus/stage_versions.json");
    let contents =
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let key = "\"generate\"";
    let start = contents
        .find(key)
        .ok_or_else(|| format!("{}: missing \"generate\" key", path.display()))?
        + key.len();
    let after = contents[start..].trim_start();
    let after = after
        .strip_prefix(':')
        .ok_or_else(|| format!("{}: missing ':' after \"generate\"", path.display()))?
        .trim_start();
    let after = after
        .strip_prefix('"')
        .ok_or_else(|| format!("{}: \"generate\" value is not a string", path.display()))?;
    let end = after
        .find('"')
        .ok_or_else(|| format!("{}: unterminated \"generate\" value", path.display()))?;
    let version = &after[..end];
    if version.is_empty() {
        return Err(format!("{}: empty \"generate\" value", path.display()));
    }
    Ok(version.to_owned())
}

fn expected_rows(
    pin: Digest,
    inputs: &binding_inputs::Inputs,
) -> Result<Vec<(String, &'static str, String, bool)>, String> {
    binding_inputs::bootstrap_rows(&inputs.rows, Pin::new(pin))
}

fn source(
    pin: Digest,
    inputs: &binding_inputs::Inputs,
    adapter_digest: &str,
    generator_version: &str,
) -> Result<String, String> {
    let mut source = String::new();
    writeln!(source, "const PIN_DIGEST: &str = \"{}\";", pin.to_hex()).unwrap_or_default();
    writeln!(source, "const ADAPTER_DIGEST: &str = {adapter_digest:?};").unwrap_or_default();
    writeln!(
        source,
        "const GENERATOR_VERSION: &str = {generator_version:?};"
    )
    .unwrap_or_default();
    source.push_str(
        "#[cfg(unix)]\nconst ADAPTER_BYTES: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/adapter.so\"));\n",
    );
    let corpus = inputs.corpus.as_ref().map(Digest::to_hex);
    source.push_str("#[cfg(test)]\n");
    writeln!(source, "const CORPUS_DIGEST: Option<&str> = {corpus:?};").unwrap_or_default();
    source.push_str("const EXPECTED: &[(&str, &str, &str, bool)] = &[\n");
    for row in expected_rows(pin, inputs)? {
        writeln!(source, "    {row:?},").unwrap_or_default();
    }
    source.push_str("];\n");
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
    println!("cargo:rerun-if-env-changed=USERPROFILE");
    println!("cargo:rerun-if-env-changed=CRABINARY_ADAPTER_PATH");
    println!("cargo:rerun-if-changed=grants.json");
    let pin = pin_digest()?;
    let inputs = binding_inputs::read(Path::new(CORPUS))?;
    let (adapter_path, adapter_digest, adapter_bytes) = adapter()?;
    let generator_version = generator_version()?;
    write_outputs(
        pin,
        &inputs,
        &adapter_path,
        &adapter_digest,
        &adapter_bytes,
        &generator_version,
    )
}

fn write_outputs(
    pin: Digest,
    inputs: &binding_inputs::Inputs,
    adapter_path: &Path,
    adapter_digest: &str,
    adapter_bytes: &[u8],
    generator_version: &str,
) -> Result<(), String> {
    println!("cargo:rerun-if-changed={}", adapter_path.display());
    let adapter_sha256_path = PathBuf::from({
        let mut sha256_os = adapter_path.as_os_str().to_os_string();
        sha256_os.push(".sha256");
        sha256_os
    });
    println!("cargo:rerun-if-changed={}", adapter_sha256_path.display());
    let adapter_target = variable("OUT_DIR")?.join("adapter.so");
    fs::write(&adapter_target, adapter_bytes)
        .map_err(|error| format!("{}: {error}", adapter_target.display()))?;
    let source = source(pin, inputs, adapter_digest, generator_version)?;
    let target = variable("OUT_DIR")?.join("binding.rs");
    fs::write(&target, source).map_err(|error| format!("{}: {error}", target.display()))
}
