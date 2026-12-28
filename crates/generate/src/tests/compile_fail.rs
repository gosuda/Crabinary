//! Compile-fail case 4 of the Type domain: `generate` accepts only a
//! verified `InstanceBody`. The pinned `rustc` judges each fixture against
//! the built metadata.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

const HEADER: &str = "use generate::{generate, CodeRecord};
use instance::{abi::AbiRecords, key::Options, record::{InstanceBody, RawInstance}};
use receipt::capability::Capability;
";

/// A verified body compiles.
const VERIFIED: &str = "pub fn verified(body: InstanceBody, abi: AbiRecords, options: Options) -> Result<CodeRecord, Capability> {
    let result: Result<CodeRecord, Capability> = generate(body, abi, options);
    result
}
";

/// The unverified fixture, its error code and its error line.
const UNVERIFIED: (&str, &str, u32) = (
    "pub fn unverified(raw: RawInstance, abi: AbiRecords, options: Options) -> Result<CodeRecord, Capability> {
    let result: Result<CodeRecord, Capability> = generate(raw, abi, options);
    result
}
",
    "E0308",
    5,
);

/// The built metadata files and the directories of their dependencies.
#[derive(Default)]
struct Built {
    externs: Vec<String>,
    search: BTreeSet<PathBuf>,
}

impl Built {
    /// Adds the files of one `compiler-artifact` message line.
    fn add(&mut self, line: &str) {
        let Some((_, rest)) = line.split_once(r#""filenames":[""#) else {
            return;
        };
        let files = rest.split(r#""]"#).next().unwrap_or_default();
        for file in files.split(r#"",""#).map(Path::new) {
            self.add_file(file);
        }
    }

    fn add_file(&mut self, file: &Path) {
        self.search.extend(file.parent().map(Path::to_path_buf));
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let library = name
            .strip_prefix("lib")
            .and_then(|name| name.strip_suffix(".rmeta"))
            .map(|name| name.split_once('-').map_or(name, |(library, _)| library));
        if let Some(library @ ("generate" | "instance" | "receipt")) = library {
            self.externs.push(format!("{library}={}", file.display()));
        }
    }
}

/// Asks Cargo for the artifact paths, which depend on its directory layout.
fn build() -> Result<Built, Box<dyn Error>> {
    let output = Command::new(env!("CARGO"))
        .args(["build", "--package", "generate", "--lib"])
        .args(["--locked", "--offline", "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()?;
    assert!(output.status.success(), "cargo build failed");
    let mut built = Built::default();
    String::from_utf8(output.stdout)?
        .lines()
        .for_each(|line| built.add(line));
    assert_eq!(built.externs.len(), 3, "{:?}", built.externs);
    Ok(built)
}

/// Compiles one fixture and returns each located error as `line code`.
fn errors(built: &Built, dir: &Path, fixture: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let source = dir.join("fixture.rs");
    std::fs::write(&source, format!("{HEADER}{fixture}"))?;
    let mut rustc = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    rustc
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .args(["--error-format=short", "--crate-name=fixture"])
        .arg("--out-dir")
        .arg(dir);
    built.externs.iter().for_each(|entry| {
        rustc.args(["--extern", entry]);
    });
    built.search.iter().for_each(|search| {
        rustc
            .arg("-L")
            .arg(format!("dependency={}", search.display()));
    });
    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = rustc.arg(&source).current_dir(manifest).output()?;
    let stderr = String::from_utf8(output.stderr)?;
    let found: Vec<_> = stderr.lines().filter_map(located_error).collect();
    assert_eq!(output.status.success(), found.is_empty(), "{stderr}");
    Ok(found)
}

/// `path:line:column: error[code]: message` as `line code`; the summary line
/// has no location.
fn located_error(line: &str) -> Option<String> {
    let (location, rest) = line.split_once(": error")?;
    let number = location.rsplit(':').nth(1)?;
    let code = rest.strip_prefix('[')?.split_once(']')?.0;
    Some(format!("{number} {code}"))
}

fn check_fixtures(dir: &Path) -> Result<(), Box<dyn Error>> {
    let built = build()?;
    assert_eq!(errors(&built, dir, VERIFIED)?, Vec::<String>::new());
    let (fixture, code, line) = UNVERIFIED;
    let found = errors(&built, dir, fixture)?;
    assert_eq!(found, [format!("{line} {code}")], "{fixture}");
    Ok(())
}

fn check_unverified_body() {
    let dir = std::env::temp_dir().join(format!("generate-unverified-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture directory");
    let result = check_fixtures(&dir);
    std::fs::remove_dir_all(&dir).expect("fixture directory removal");
    result.expect("fixtures compile against the built metadata");
}

#[test]
fn unverified_body_is_rejected() {
    check_unverified_body();
}
