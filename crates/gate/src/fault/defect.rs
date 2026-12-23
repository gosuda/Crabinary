//! The planted faults as exact edits of the disposable copy.

pub(super) mod budget;
mod version;

use std::path::Path;

use super::{Request, inventory, repo};
use crate::failure::Failure;

/// One edit of a planted fault.
pub(super) enum Edit {
    /// Replaces the one occurrence of the second text by the third.
    Replace(&'static str, &'static str, &'static str),
    /// Inserts the third text as a line after the first line that holds the second.
    After(&'static str, &'static str, &'static str),
    Append(&'static str, &'static str),
    Create(&'static str, &'static [u8]),
    RemoveDir(&'static str),
    /// Raises the version of one crate by one patch level.
    Bump(&'static str),
    /// Sets the budget that row `cost` uses to 1 s.
    Budget,
    /// Links the pinned LLVM library into each executable of `crabinary`.
    Llvm,
    /// The files that the edit changes do not exist yet.
    Pending(&'static str),
}

impl Edit {
    /// The existing file that the edit needs.
    pub(super) fn target(&self) -> Option<&'static str> {
        match self {
            Edit::Replace(path, ..) | Edit::After(path, ..) | Edit::Append(path, _) => Some(path),
            Edit::Llvm => Some(BUILD_RS),
            _ => None,
        }
    }
}

const BUILD_RS: &str = "crates/crabinary/build.rs";

/// What a fault changed in the copy.
#[derive(Default)]
pub(super) struct Changes {
    pub(super) paths: Vec<String>,
    /// The line of the first inserted line.
    pub(super) line: usize,
    pub(super) relock: bool,
}

/// Applies the defect, raises the stage versions it affects and marks added files.
pub(super) fn apply(copy: &Path, request: &Request) -> Result<Changes, Failure> {
    let mut changes = Changes {
        relock: request.case.relock,
        ..Changes::default()
    };
    for edit in request.case.edits {
        let path = apply_one(copy, edit, request, &mut changes.line)?;
        changes.paths.push(path);
    }
    version::raise(copy, &mut changes)?;
    if changes.relock {
        repo::relock(copy)?;
    }
    Ok(changes)
}

fn apply_one(
    copy: &Path,
    edit: &Edit,
    request: &Request,
    line: &mut usize,
) -> Result<String, Failure> {
    match edit {
        Edit::Replace(path, from, to) => replace(copy, path, from, to),
        Edit::After(path, anchor, text) => after(copy, path, anchor, text).map(|at| {
            *line = at;
            path.to_string()
        }),
        Edit::Append(path, text) => append(copy, path, text),
        Edit::Create(path, bytes) => create(copy, path, bytes),
        Edit::RemoveDir(path) => remove(copy, path),
        Edit::Bump(name) => bump(copy, name),
        Edit::Budget => budget::lower(copy, request.stage, request.state.as_deref()),
        Edit::Llvm => link_llvm(copy),
        Edit::Pending(reason) => Err(Failure::tool(format!("not run, {reason}"))),
    }
}

fn read(copy: &Path, path: &str) -> Result<String, Failure> {
    let full = copy.join(path);
    std::fs::read_to_string(&full).map_err(|error| Failure::at(&full, error))
}

fn write(copy: &Path, path: &str, bytes: &[u8]) -> Result<String, Failure> {
    let full = copy.join(path);
    inventory::create_parent(&full)?;
    std::fs::write(&full, bytes).map_err(|error| Failure::at(&full, error))?;
    Ok(path.to_string())
}

fn replace(copy: &Path, path: &str, from: &str, to: &str) -> Result<String, Failure> {
    let text = read(copy, path)?;
    if text.matches(from).count() != 1 {
        return Err(Failure::tool(format!(
            "{path}: the text of the defect does not occur once"
        )));
    }
    write(copy, path, text.replace(from, to).as_bytes())
}

/// Returns the line number of the inserted line.
fn after(copy: &Path, path: &str, anchor: &str, inserted: &str) -> Result<usize, Failure> {
    let text = read(copy, path)?;
    let mut lines: Vec<&str> = text.split('\n').collect();
    let at = lines
        .iter()
        .position(|candidate| candidate.contains(anchor))
        .ok_or_else(|| Failure::tool(format!("{path}: no line holds `{anchor}`")))?;
    lines.insert(at + 1, inserted);
    write(copy, path, lines.join("\n").as_bytes())?;
    Ok(at + 2)
}

fn append(copy: &Path, path: &str, added: &str) -> Result<String, Failure> {
    let mut text = read(copy, path)?;
    text.push_str(added);
    write(copy, path, text.as_bytes())
}

fn create(copy: &Path, path: &str, bytes: &[u8]) -> Result<String, Failure> {
    write(copy, path, bytes)?;
    repo::git(copy, &["add", "--intent-to-add", "-f", "--", path])?;
    Ok(path.to_string())
}

fn remove(copy: &Path, path: &str) -> Result<String, Failure> {
    let full = copy.join(path);
    std::fs::remove_dir_all(&full).map_err(|error| Failure::at(&full, error))?;
    Ok(path.to_string())
}

fn bump(copy: &Path, name: &str) -> Result<String, Failure> {
    version::bump(copy, name)?;
    Ok(format!("crates/{name}/Cargo.toml"))
}

fn link_llvm(copy: &Path) -> Result<String, Failure> {
    let lib = pin_lib()?;
    let lines = format!(
        "    let lib = \"{lib}\";\n    \
         println!(\"cargo:rustc-link-arg-bins=-Wl,--no-as-needed\");\n    \
         println!(\"cargo:rustc-link-arg-bins=-L{{lib}}\");\n    \
         println!(\"cargo:rustc-link-arg-bins=-Wl,-rpath,{{lib}}\");\n    \
         println!(\"cargo:rustc-link-arg-bins=-lLLVM-23-rust-1.100.1-stable\");"
    );
    after(copy, BUILD_RS, "fn main(", &lines)?;
    Ok(BUILD_RS.to_string())
}

fn pin_lib() -> Result<String, Failure> {
    let home = std::env::var("RUSTUP_HOME")
        .or_else(|_| std::env::var("HOME").map(|home| format!("{home}/.rustup")))
        .map_err(|error| Failure::tool(format!("infrastructure: HOME: {error}")))?;
    Ok(format!(
        "{home}/toolchains/1.100.1-x86_64-unknown-linux-gnu/lib"
    ))
}
