//! The dependency order of the recorded compile invocations. Start order is
//! not enough: Cargo can start a test target before the binary whose path it
//! only reads through `CARGO_BIN_EXE_<name>`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::record::Invocation;
use crate::failure::Failure;

#[cfg(test)]
mod tests;

/// The device and inode of the file at `path`.
pub(super) fn identity(path: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(path)
        .ok()
        .map(|found| (found.dev(), found.ino()))
}

/// The unit that wrote each output file, by path and by file identity.
#[derive(Default)]
struct Producers {
    paths: BTreeMap<PathBuf, usize>,
    identities: BTreeMap<(u64, u64), usize>,
}

/// The crate name and extra file name that each output file of a unit holds.
fn stem(invocation: &Invocation) -> String {
    let crate_name = invocation
        .value("--crate-name")
        .unwrap_or_default()
        .to_string_lossy();
    let extra = invocation
        .args
        .iter()
        .find_map(|arg| arg.to_str()?.strip_prefix("extra-filename="))
        .unwrap_or_default();
    format!("{crate_name}{extra}")
}

fn record_outputs(
    producers: &mut Producers,
    unit: usize,
    invocation: &Invocation,
) -> Result<(), Failure> {
    let Some(directory) = invocation.value("--out-dir").map(Path::new) else {
        return Ok(());
    };
    let stem = stem(invocation);
    let entries = std::fs::read_dir(directory)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|error| Failure::at(directory, error))?;
    let matching = entries
        .into_iter()
        .filter(|entry| entry.file_name().to_string_lossy().contains(&stem));
    for entry in matching {
        let path = entry.path();
        if let Some(found) = identity(&path) {
            producers.identities.insert(found, unit);
        }
        producers.paths.insert(path, unit);
    }
    Ok(())
}

impl Producers {
    fn of(&self, path: &Path) -> Option<usize> {
        if let Some(unit) = self.paths.get(path) {
            return Some(*unit);
        }
        self.identities.get(&identity(path)?).copied()
    }
}

/// The paths that a unit reads: each `--extern` file and each environment
/// value, which holds the uplifted binaries of `CARGO_BIN_EXE_<name>`.
fn reads(invocation: &Invocation) -> impl Iterator<Item = &Path> {
    let externs = invocation
        .args
        .windows(2)
        .filter(|pair| pair[0] == "--extern")
        .filter_map(|pair| {
            let bytes = pair[1].as_bytes();
            let at = bytes.iter().position(|byte| *byte == b'=')?;
            Some(Path::new(OsStr::from_bytes(&bytes[at + 1..])))
        });
    let values = invocation
        .env
        .iter()
        .map(|(_, value)| Path::new(value.as_os_str()));
    externs.chain(values)
}

/// `invocations` with each unit after every unit whose outputs it reads, and
/// otherwise in start order.
pub(super) fn dependency_order(invocations: Vec<Invocation>) -> Result<Vec<Invocation>, Failure> {
    let mut producers = Producers::default();
    for (unit, invocation) in invocations.iter().enumerate() {
        record_outputs(&mut producers, unit, invocation)?;
    }
    let mut pending: Vec<(usize, BTreeSet<usize>, Invocation)> = invocations
        .into_iter()
        .enumerate()
        .map(|(unit, invocation)| {
            let needed = reads(&invocation)
                .filter_map(|path| producers.of(path))
                .filter(|producer| *producer != unit)
                .collect();
            (unit, needed, invocation)
        })
        .collect();
    let mut placed = BTreeSet::new();
    let mut ordered = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let next = pending
            .iter()
            .position(|(_, needed, _)| needed.is_subset(&placed))
            .ok_or_else(|| Failure::tool("the recorded invocations form a cycle"))?;
        let (unit, _, invocation) = pending.remove(next);
        placed.insert(unit);
        ordered.push(invocation);
    }
    Ok(ordered)
}
