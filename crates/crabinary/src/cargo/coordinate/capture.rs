//! Cross-host lock-file control channel holding Cargo runtime execution until build validation.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::super::runner::normalize_lexical_path;
use super::super::verify::VerifiedArtifactFile;
use crate::cargo_1_101::ResolvedRunner;

static CAPTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[cfg(not(unix))]
const WINDOWS_LAUNCHER_NAME: &str = "crab-capture-gate.exe";

#[derive(Default)]
pub(super) struct RunnerEnvPatch {
    pub(super) capture_bin: Option<String>,
    pub(super) prepended_path_dir: Option<PathBuf>,
    pub(super) has_user_runner: bool,
}

pub(super) struct CaptureControl {
    dir: PathBuf,
    hold: Option<File>,
    staged_locks: Vec<File>,
}

impl CaptureControl {
    pub(super) fn start() -> io::Result<Self> {
        let root = platform::fs::temporary_root()?;
        let dir = allocate_unguessable_private_dir(&root)?;
        let mut control = Self {
            dir,
            hold: None,
            staged_locks: Vec::new(),
        };
        let hold = open_control_file(&control.dir.join("hold"))?;
        hold.lock()?;
        control.hold = Some(hold);
        Ok(control)
    }

    pub(super) fn dir_path(&self) -> &Path {
        &self.dir
    }

    pub(super) fn write_chain_spec(
        &self,
        slot: usize,
        runner: &ResolvedRunner,
    ) -> io::Result<String> {
        let name = format!("chain-{slot}");
        let mut file = open_control_file(&self.dir.join(&name))?;
        write_chain_payload(&mut file, runner)?;
        file.flush()?;
        Ok(name)
    }

    pub(super) fn write_verified_executables(
        &mut self,
        files: &[VerifiedArtifactFile],
    ) -> io::Result<()> {
        if self.hold.is_none() {
            return Ok(());
        }
        publish_verified_executables(&self.dir, &mut self.staged_locks, files)
    }

    pub(super) fn release(&mut self) -> io::Result<()> {
        let mut marker = open_control_file(&self.dir.join("allow"))?;
        marker.write_all(b"1")?;
        marker.flush()?;
        drop(self.hold.take());
        Ok(())
    }

    pub(super) fn abort_and_terminate_children(&mut self) {
        drop(self.hold.take());
        let Ok(contents) = fs::read_to_string(self.dir.join("children")) else {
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
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub(super) fn string_runner_command(
    control: &CaptureControl,
    crab: &Path,
    mode: &str,
    chain_id: &str,
    patch: &mut RunnerEnvPatch,
) -> io::Result<String> {
    let crab_str = crab.to_string_lossy();
    if !crab_str.chars().any(char::is_whitespace) {
        return Ok([
            crab_str.as_ref(),
            crate::cargo::CAPTURE_INVOCATION,
            "__crabinary_env_dir",
            mode,
            chain_id,
        ]
        .join(" "));
    }
    spaced_string_runner_command(control, crab, &crab_str, mode, chain_id, patch)
}

#[cfg(unix)]
fn spaced_string_runner_command(
    control: &CaptureControl,
    crab: &Path,
    crab_str: &str,
    mode: &str,
    chain_id: &str,
    patch: &mut RunnerEnvPatch,
) -> io::Result<String> {
    let _ = (control, crab);
    let delim = [':', ',', '@', '%', '+', '=', '~', '\x1f']
        .into_iter()
        .find(|&ch| !crab_str.contains(ch))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "crab path contains all shell field delimiters",
            )
        })?;
    patch.capture_bin = Some(format!("exec{delim}{crab_str}{delim}"));
    Ok(format!(
        "/bin/sh -fc IFS={delim};$CRABINARY_CAPTURE_BIN\"$@\" sh {} __crabinary_env_dir {mode} {chain_id}",
        crate::cargo::CAPTURE_INVOCATION
    ))
}

#[cfg(not(unix))]
fn spaced_string_runner_command(
    control: &CaptureControl,
    crab: &Path,
    crab_str: &str,
    mode: &str,
    chain_id: &str,
    patch: &mut RunnerEnvPatch,
) -> io::Result<String> {
    let _ = crab_str;
    let dst = control.dir_path().join(WINDOWS_LAUNCHER_NAME);
    if !dst.exists() {
        fs::hard_link(crab, &dst).or_else(|_| fs::copy(crab, &dst).map(|_| ()))?;
    }
    let dst_str = dst.to_string_lossy();
    let head = if dst_str.chars().any(char::is_whitespace) {
        patch.prepended_path_dir = Some(control.dir_path().to_path_buf());
        WINDOWS_LAUNCHER_NAME
    } else {
        dst_str.as_ref()
    };
    Ok([
        head,
        crate::cargo::CAPTURE_INVOCATION,
        "__crabinary_env_dir",
        mode,
        chain_id,
    ]
    .join(" "))
}

fn publish_verified_executables(
    control_dir: &Path,
    staged_locks: &mut Vec<File>,
    files: &[VerifiedArtifactFile],
) -> io::Result<()> {
    let pid = platform::process::current_process_id();
    let cwd = platform::process::working_directory()?;
    let mut out = open_control_file(&control_dir.join("verified-execs"))?;
    out.write_all(b"VEXEC2\0")?;
    for (slot, item) in files.iter().enumerate() {
        let exec_path = resolve_or_stage_exec(control_dir, pid, slot, item, staged_locks)?;
        let identity = item
            .file
            .metadata()
            .ok()
            .and_then(|meta| platform::artifact::file_identity(&meta).ok())
            .map(|id| (id.device(), id.node()));
        write_verified_aliases(&mut out, &cwd, &item.path, &exec_path, identity)?;
    }
    out.flush()
}

fn resolve_or_stage_exec(
    control_dir: &Path,
    pid: u32,
    slot: usize,
    item: &VerifiedArtifactFile,
    staged_locks: &mut Vec<File>,
) -> io::Result<PathBuf> {
    if file_is_owner_immutable(&item.file) {
        match platform::process::process_descriptor_path(pid, &item.file) {
            Ok(fd_path) => return Ok(fd_path),
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {}
            Err(err) => return Err(err),
        }
    }
    stage_verified_copy(control_dir, slot, item, staged_locks)
}

fn stage_verified_copy(
    control_dir: &Path,
    slot: usize,
    item: &VerifiedArtifactFile,
    staged_locks: &mut Vec<File>,
) -> io::Result<PathBuf> {
    let dir = control_dir.join(format!("bin-{slot}"));
    create_private_dir(&dir)?;
    let staged = dir.join(item.path.file_name().unwrap_or_else(|| OsStr::new("bin")));
    let mut writer = open_control_file(&staged)?;
    writer.write_all(&item.bytes)?;
    writer.flush()?;
    drop(writer);
    platform::fs::mark_executable(&staged)?;
    staged_locks.push(platform::fs::open_library(&staged)?);
    Ok(staged)
}

fn file_is_owner_immutable(file: &File) -> bool {
    file.metadata()
        .is_ok_and(|meta| platform::fs::is_owner_only_writable(&meta))
}

fn write_verified_aliases(
    out: &mut File,
    cwd: &Path,
    artifact_path: &Path,
    exec_path: &Path,
    identity: Option<(u64, u64)>,
) -> io::Result<()> {
    let lexical = normalize_lexical_path(&cwd.join(artifact_path));
    write_verified_record(out, &lexical, exec_path, identity)?;
    if let (Some(parent), Some(name)) = (lexical.parent(), lexical.file_name())
        && let Ok(canon_parent) = parent.canonicalize()
    {
        let canon = canon_parent.join(name);
        if canon != lexical {
            write_verified_record(out, &canon, exec_path, identity)?;
        }
    }
    Ok(())
}

fn write_verified_record(
    out: &mut File,
    key: &Path,
    value: &Path,
    identity: Option<(u64, u64)>,
) -> io::Result<()> {
    write_length_prefixed_path(out, key)?;
    write_length_prefixed_path(out, value)?;
    match identity {
        Some((dev, ino)) => {
            out.write_all(&[1])?;
            out.write_all(&dev.to_le_bytes())?;
            out.write_all(&ino.to_le_bytes())
        }
        None => out.write_all(&[0; 17]),
    }
}

fn write_length_prefixed_path(out: &mut File, path: &Path) -> io::Result<()> {
    let encoded = platform::fs::encode_path(path);
    let len = u32::try_from(encoded.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "encoded path exceeds u32"))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(&encoded)
}

fn write_chain_payload(file: &mut File, runner: &ResolvedRunner) -> io::Result<()> {
    match runner {
        ResolvedRunner::AmbiguousCfg => file.write_all(b"AMBIGUOUS\0"),
        ResolvedRunner::Selected { words, .. } => {
            file.write_all(b"OK\0")?;
            for word in words {
                file.write_all(word.as_bytes())?;
                file.write_all(b"\0")?;
            }
            Ok(())
        }
    }
}

fn allocate_unguessable_private_dir(root: &Path) -> io::Result<PathBuf> {
    let mut last_err = io::Error::new(io::ErrorKind::AlreadyExists, "capture dir collision");
    for attempt in 0_u64..64 {
        let candidate = root.join(random_capture_dir_name(attempt));
        if fs::symlink_metadata(&candidate).is_ok() {
            continue;
        }
        match create_private_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn random_capture_dir_name(attempt: u64) -> String {
    let seq = CAPTURE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(platform::process::current_process_id());
    let hi = hash_entropy(pid ^ seq, attempt);
    let lo = hash_entropy(seq.rotate_left(17), attempt ^ 0x9E37_79B9_7F4A_7C15);
    format!("crab-cap-{hi:016x}{lo:016x}")
}

fn hash_entropy(a: u64, b: u64) -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(a);
    hasher.write_u64(b);
    hasher.finish()
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    match platform::fs::ensure_owned_private_directory(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            fs::create_dir(dir)?;
            let _ = platform::fs::make_directory_private(dir);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn open_control_file(path: &Path) -> io::Result<File> {
    match platform::fs::open_private_update_file(path) {
        Ok(file) => Ok(file),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path),
        Err(err) => Err(err),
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
