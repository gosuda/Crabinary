use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use receipt::keys::Pin;

use super::{Prepared, Request, SCRATCH_TABLE};
use crate::failure::Failure;
use crate::manifest::Manifest;

fn resolved(path: &Path) -> Result<PathBuf, Failure> {
    path.canonicalize()
        .map_err(|error| Failure::at(path, error))
}

fn is_shipped(path: &Path) -> bool {
    path.ancestors().any(|ancestor| {
        ancestor.ends_with("crates/gate/corpus") || ancestor.ends_with("crates/crabinary")
    })
}

fn protected_directory(manifest: &Manifest) -> Result<bool, Failure> {
    let directory = resolved(&Path::new(".").join(manifest.directory()))?;
    let table = directory.join(SCRATCH_TABLE);
    Ok(is_shipped(&directory) || (table.is_symlink() && is_shipped(&resolved(&table)?)))
}

/// A prerecorded outcome cannot be used to qualify the shipped manifest.
pub(super) fn classify(request: &Request<'_>, manifest: &Manifest) -> Result<bool, Failure> {
    let path = resolved(&request.manifest)?;
    let shipped = request
        .root
        .join(super::SHIPPED)
        .canonicalize()
        .is_ok_and(|p| p == path);
    if manifest.outcomes.is_some()
        && (shipped || is_shipped(&path) || protected_directory(manifest)?)
    {
        return Err(Failure::tool("outcomes are refused outside a fixture run"));
    }
    Ok(shipped)
}

pub(super) fn write_scratch_table(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: Pin,
) -> Result<(), Failure> {
    let table = super::fixture_pass(request, prepared, pin)?.table()?;
    let path = prepared.directory.join(SCRATCH_TABLE);
    replace(&path, &table)
}

fn replace(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let staged = path.with_file_name(format!(
        ".grants-{}-{n}.tmp",
        platform::process::current_process_id()
    ));
    let mut file = File::create_new(&staged).map_err(|error| Failure::at(&staged, error))?;
    let written = file.write_all(bytes);
    drop(file);
    written
        .and_then(|()| std::fs::rename(&staged, path))
        .map_err(|error| {
            let _ = std::fs::remove_file(&staged);
            Failure::at(path, error)
        })
}
