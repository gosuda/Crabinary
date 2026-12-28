//! Translate the compiler's private output names before Cargo or a receipt sees them.

use std::fs;
use std::path::{Path, PathBuf};

use super::Staging;
use crate::compiler_1_101::stderr_artifact;

impl Staging {
    pub(in crate::role) fn rebase_outputs(
        &self,
        expected: &mut Vec<PathBuf>,
        diagnostics: &mut Vec<u8>,
    ) -> Result<(), PathBuf> {
        expected.retain(|path| !self.is_inventory(path));
        for path in expected {
            *path = self.destination(path)?;
        }
        rebase_artifacts(self, diagnostics)
    }

    fn is_inventory(&self, path: &Path) -> bool {
        self.capture
            .as_ref()
            .is_some_and(|capture| capture.path == path)
    }

    fn destination(&self, path: &Path) -> Result<PathBuf, PathBuf> {
        let private = path.parent().and_then(|dir| dir.canonicalize().ok());
        let parent = private.as_ref().and_then(|dir| self.directories.get(dir));
        let (Some(parent), Some(name)) = (parent, path.file_name()) else {
            return Err(path.to_owned());
        };
        let destination = parent.join(name);
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
            return Err(destination);
        }
        Ok(destination)
    }
}

fn rebase_artifacts(staging: &Staging, diagnostics: &mut Vec<u8>) -> Result<(), PathBuf> {
    if !diagnostics
        .windows(b"\"artifact\"".len())
        .any(|window| window == b"\"artifact\"")
    {
        return Ok(());
    }
    let mut rebased = Vec::with_capacity(diagnostics.len());
    for line in diagnostics.split_inclusive(|byte| *byte == b'\n') {
        let Some(path) = stderr_artifact(line) else {
            rebased.extend_from_slice(line);
            continue;
        };
        if !staging.is_inventory(&path) {
            let destination = staging.destination(&path)?;
            replace_artifact(&mut rebased, line, &path, &destination)?;
        }
    }
    *diagnostics = rebased;
    Ok(())
}

pub(in crate::role) fn discard_artifacts(diagnostics: &mut Vec<u8>) {
    let mut retained = 0;
    let mut offset = 0;
    while offset < diagnostics.len() {
        let remaining = &diagnostics[offset..];
        let len = remaining
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(remaining.len(), |idx| idx + 1);
        if stderr_artifact(&remaining[..len]).is_none() {
            diagnostics.copy_within(offset..offset + len, retained);
            retained += len;
        }
        offset += len;
    }
    diagnostics.truncate(retained);
}

fn replace_artifact(
    output: &mut Vec<u8>,
    line: &[u8],
    staged: &Path,
    destination: &Path,
) -> Result<(), PathBuf> {
    let old = sonic_rs::to_vec(staged).map_err(|_| staged.to_owned())?;
    let new = sonic_rs::to_vec(destination).map_err(|_| destination.to_owned())?;
    let start = line
        .windows(old.len())
        .position(|window| window == old)
        .ok_or_else(|| staged.to_owned())?;
    output.extend_from_slice(&line[..start]);
    output.extend_from_slice(&new);
    output.extend_from_slice(&line[start + old.len()..]);
    Ok(())
}
