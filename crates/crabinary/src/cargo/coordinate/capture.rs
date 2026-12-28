//! Descriptor-bound lock-file control channel and execution-capable staging for Cargo runtime gating.

mod stage;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;
use receipt::mac::KEY_LEN;

use super::super::runner::normalize_lexical_path;
use super::super::verify::VerifiedArtifactFile;
use crate::cargo_1_101::ResolvedRunner;
use crate::receipt_auth::{
    allocate_contained_private_dir, remove_empty_non_symlink_dir, select_trusted_temp_root,
};
use stage::{StageAuth, StagedProfiles, resolve_or_stage_exec};

type StageRemap = Option<(PathBuf, PathBuf)>;

pub(super) struct CaptureControl {
    dir_path: PathBuf,
    dir_handle: ContainedDirectory,
    stage_path: PathBuf,
    stage_handle: ContainedDirectory,
    hold: Option<File>,
    staged_locks: Vec<File>,
}

impl CaptureControl {
    pub(super) fn start(
        store_dir: Option<&Path>,
        target_dir: &Path,
        no_store: bool,
    ) -> io::Result<Self> {
        let effective_store = (!no_store).then_some(store_dir).flatten();
        let control_root = select_trusted_temp_root(effective_store, target_dir, false)?;
        let stage_root = select_trusted_temp_root(effective_store, target_dir, true)?;
        let (dir_path, dir_handle) = allocate_contained_private_dir(&control_root, "crab-cap")?;
        let (stage_path, stage_handle) =
            match allocate_contained_private_dir(&stage_root, "crab-stg") {
                Ok(pair) => pair,
                Err(err) => {
                    dir_handle.remove_children_except(None);
                    remove_empty_non_symlink_dir(&dir_path);
                    return Err(err);
                }
            };
        let mut control = Self {
            dir_path,
            dir_handle,
            stage_path,
            stage_handle,
            hold: None,
            staged_locks: Vec::new(),
        };
        let hold = control.dir_handle.open_private_file("hold")?;
        hold.lock()?;
        control.hold = Some(hold);
        Ok(control)
    }

    pub(super) fn dir_path(&self) -> &Path {
        &self.dir_path
    }

    pub(super) fn stage_dir_path(&self) -> &Path {
        &self.stage_path
    }

    pub(super) fn write_chain_spec(&self, slot: usize, runner: &ResolvedRunner) -> io::Result<()> {
        let name = format!("chain-{slot}");
        let payload = encode_chain_payload(runner);
        let _ = self.dir_handle.write_atomic_file(&name, &payload)?;
        Ok(())
    }

    pub(super) fn write_verified_executables(
        &mut self,
        files: &[VerifiedArtifactFile],
        auth: (&Path, &[u8; KEY_LEN]),
    ) -> io::Result<()> {
        if self.hold.is_none() {
            return Ok(());
        }
        let payload = build_verified_executables_table(
            &self.stage_handle,
            &self.stage_path,
            &mut self.staged_locks,
            files,
            StageAuth {
                receipts_dir: auth.0,
                key: auth.1,
            },
        )?;
        let _ = self
            .dir_handle
            .write_atomic_file("verified-execs", &payload)?;
        Ok(())
    }

    pub(super) fn release(&mut self) -> io::Result<()> {
        let _ = self.dir_handle.write_atomic_file("allow", b"1")?;
        drop(self.hold.take());
        Ok(())
    }

    pub(super) fn abort_and_terminate_children(&mut self) {
        drop(self.hold.take());
        let Ok(raw) = self.dir_handle.read_private_file("children") else {
            return;
        };
        let Ok(contents) = std::str::from_utf8(&raw) else {
            return;
        };
        for line in contents.lines() {
            terminate_recorded_child(line);
        }
    }
}

impl Drop for CaptureControl {
    fn drop(&mut self) {
        drop(self.hold.take());
        self.staged_locks.clear();
        self.dir_handle.remove_children_except(None);
        self.stage_handle.remove_children_except(None);
        remove_empty_non_symlink_dir(&self.dir_path);
        remove_empty_non_symlink_dir(&self.stage_path);
    }
}

fn build_verified_executables_table(
    stage_handle: &ContainedDirectory,
    stage_path: &Path,
    staged_locks: &mut Vec<File>,
    files: &[VerifiedArtifactFile],
    auth: StageAuth<'_>,
) -> io::Result<Vec<u8>> {
    let pid = platform::process::current_process_id();
    let cwd = platform::process::working_directory()?;
    let mut profiles = StagedProfiles::default();
    let mut out = Vec::from(b"VEXEC3\0");
    for item in files {
        let (exec_path, remap) = resolve_or_stage_exec(
            stage_handle,
            stage_path,
            pid,
            item,
            files,
            auth,
            (&mut profiles, staged_locks),
        )?;
        let identity = item
            .file
            .metadata()
            .ok()
            .and_then(|meta| platform::artifact::file_identity(&meta).ok())
            .map(|id| (id.device(), id.node()));
        append_verified_aliases(
            &mut out,
            &cwd,
            &item.path,
            &exec_path,
            identity,
            remap.as_ref(),
        )?;
    }
    Ok(out)
}

fn append_verified_aliases(
    out: &mut Vec<u8>,
    cwd: &Path,
    artifact_path: &Path,
    exec_path: &Path,
    identity: Option<(u64, u64)>,
    remap: Option<&(PathBuf, PathBuf)>,
) -> io::Result<()> {
    let lexical = normalize_lexical_path(&cwd.join(artifact_path));
    append_verified_record(out, &lexical, exec_path, identity, remap)?;
    if let (Some(parent), Some(name)) = (lexical.parent(), lexical.file_name())
        && let Ok(canon_parent) = parent.canonicalize()
    {
        let canon = canon_parent.join(name);
        if canon != lexical {
            append_verified_record(out, &canon, exec_path, identity, remap)?;
        }
    }
    Ok(())
}

fn append_verified_record(
    out: &mut Vec<u8>,
    key: &Path,
    value: &Path,
    identity: Option<(u64, u64)>,
    remap: Option<&(PathBuf, PathBuf)>,
) -> io::Result<()> {
    append_length_prefixed_path(out, key)?;
    append_length_prefixed_path(out, value)?;
    match identity {
        Some((dev, ino)) => {
            out.push(1);
            out.extend_from_slice(&dev.to_le_bytes());
            out.extend_from_slice(&ino.to_le_bytes());
        }
        None => out.extend_from_slice(&[0; 17]),
    }
    match remap {
        Some((orig_root, staged_root)) => {
            out.push(1);
            append_length_prefixed_path(out, orig_root)?;
            append_length_prefixed_path(out, staged_root)?;
        }
        None => out.push(0),
    }
    Ok(())
}

fn append_length_prefixed_path(out: &mut Vec<u8>, path: &Path) -> io::Result<()> {
    let encoded = platform::fs::encode_path(path);
    let len = u32::try_from(encoded.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "encoded path exceeds u32"))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&encoded);
    Ok(())
}

fn encode_chain_payload(runner: &ResolvedRunner) -> Vec<u8> {
    match runner {
        ResolvedRunner::AmbiguousCfg => Vec::from(b"AMBIGUOUS\0"),
        ResolvedRunner::Selected { words, .. } => {
            let mut out = Vec::from(b"OK\0");
            for word in words {
                out.extend_from_slice(word.as_bytes());
                out.push(0);
            }
            out
        }
    }
}

fn terminate_recorded_child(line: &str) {
    let mut parts = line.split_whitespace();
    let (Some(pid_str), Some(start_str)) = (parts.next(), parts.next()) else {
        return;
    };
    let (Ok(pid), Ok(start)) = (pid_str.parse::<u32>(), start_str.parse::<u64>()) else {
        return;
    };
    let _ = platform::process::terminate_if_current(pid, start);
}

/// Terminates live descendants of `root_pid` verified by their host start token.
pub(super) fn terminate_descendants_of(root_pid: u32) {
    let Ok(table) = platform::process::table() else {
        return;
    };
    for (&pid, info) in &table {
        if pid != root_pid && has_ancestor(pid, root_pid, &table) {
            let _ = platform::process::terminate_if_current(pid, info.start);
        }
    }
}

fn has_ancestor(
    mut current: u32,
    ancestor: u32,
    table: &BTreeMap<u32, platform::process::Process>,
) -> bool {
    for _ in 0..32 {
        let Some(proc_info) = table.get(&current) else {
            return false;
        };
        if proc_info.parent == ancestor {
            return true;
        }
        if proc_info.parent == 0 || proc_info.parent == current {
            return false;
        }
        current = proc_info.parent;
    }
    false
}
