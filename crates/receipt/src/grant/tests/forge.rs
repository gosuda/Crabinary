//! Compile-fail case 3 (E0451): a crate outside `receipt` cannot write a
//! `Grant` literal. The pinned `rustc` judges it against the built rlib.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde::Deserialize;

/// Names every field of `Grant`. `LITERAL_LINE` holds the literal.
const FORGERY: &str = "use receipt::{capability::Capability, grant::{Binding, Grant}};
pub fn forge(capability: Capability, binding: Binding) -> Grant {
    Grant { capability, binding }
}
";
const LITERAL_LINE: usize = 3;

#[derive(Deserialize)]
struct Target {
    name: String,
}

#[derive(Deserialize)]
struct Message {
    target: Option<Target>,
    filenames: Option<Vec<PathBuf>>,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct Span {
    line_start: usize,
    is_primary: bool,
}

#[derive(Deserialize)]
struct Diagnostic {
    level: String,
    code: Option<Code>,
    spans: Vec<Span>,
}

impl Diagnostic {
    /// Whether this is an error other than the final error count.
    fn is_error(&self) -> bool {
        self.level == "error" && (self.code.is_some() || !self.spans.is_empty())
    }

    fn code(&self) -> Option<&str> {
        self.code.as_ref().map(|code| code.code.as_str())
    }

    fn primary_lines(&self) -> BTreeSet<usize> {
        let primary = self.spans.iter().filter(|span| span.is_primary);
        primary.map(|span| span.line_start).collect()
    }
}

/// The `receipt` rlib and the directories that hold it and its dependencies.
#[derive(Default)]
struct Built {
    rlib: PathBuf,
    search: BTreeSet<PathBuf>,
}

impl Built {
    fn add(&mut self, message: Message) {
        let files = message.filenames.unwrap_or_default();
        let parents = files.iter().filter_map(|file| file.parent());
        self.search.extend(parents.map(Path::to_path_buf));
        if message
            .target
            .is_some_and(|target| target.name == "receipt")
        {
            let rlib = |file: &PathBuf| file.extension().is_some_and(|ext| ext == "rlib");
            self.rlib = files.into_iter().find(rlib).unwrap_or_default();
        }
    }
}

/// Asks Cargo for the artifact paths, which depend on its directory layout.
fn build_receipt() -> Result<Built, Box<dyn Error>> {
    let output = Command::new(env!("CARGO"))
        .args(["build", "--package", "receipt", "--lib"])
        .args(["--locked", "--offline", "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()?;
    assert!(output.status.success(), "{}", lossy(&output));
    let mut built = Built::default();
    for line in std::str::from_utf8(&output.stdout)?.lines() {
        built.add(sonic_rs::from_str(line)?);
    }
    Ok(built)
}

fn lossy(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Compiles `FORGERY` in `dir` as its own crate. The manifest directory makes
/// `rustc` the pinned one.
fn compile_forgery(built: &Built, dir: &Path) -> Result<Output, Box<dyn Error>> {
    let source = dir.join("forgery.rs");
    std::fs::write(&source, FORGERY)?;
    let mut rustc = Command::new("rustc");
    rustc
        .args(["--edition=2024", "--crate-type=lib", "--emit=metadata"])
        .args(["--error-format=json", "--crate-name=forgery"])
        .arg("--out-dir")
        .arg(dir)
        .arg("--extern")
        .arg(format!("receipt={}", built.rlib.display()));
    for search in &built.search {
        rustc
            .arg("-L")
            .arg(format!("dependency={}", search.display()));
    }
    let manifest = env!("CARGO_MANIFEST_DIR");
    Ok(rustc.arg(&source).current_dir(manifest).output()?)
}

fn errors(output: &Output) -> Result<Vec<Diagnostic>, Box<dyn Error>> {
    let mut errors = Vec::new();
    for line in std::str::from_utf8(&output.stderr)?.lines() {
        let diagnostic: Diagnostic = sonic_rs::from_str(line)?;
        errors.extend(Some(diagnostic).filter(Diagnostic::is_error));
    }
    Ok(errors)
}

pub(super) fn check_forged_grant() -> Result<(), Box<dyn Error>> {
    let built = build_receipt()?;
    let dir = std::env::temp_dir().join(format!("receipt-forgery-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let output = compile_forgery(&built, &dir);
    std::fs::remove_dir_all(&dir)?;
    let output = output?;
    assert!(!output.status.success(), "the forged literal compiled");
    let errors = errors(&output)?;
    let found: Vec<_> = errors
        .iter()
        .map(|error| (error.code(), error.primary_lines()))
        .collect();
    assert_eq!(
        found,
        [(Some("E0451"), BTreeSet::from([LITERAL_LINE]))],
        "{}",
        lossy(&output)
    );
    Ok(())
}
