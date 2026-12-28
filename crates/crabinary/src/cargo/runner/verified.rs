//! Verified executable table lookup, doctest staging, and owner-exclusive runner pathname pinning.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use platform::fs::{ContainedDirectory, directory_allows_execution, ensure_trusted_temp_parent};

use super::normalize_lexical_path;

static DOCTEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(super) type RawIdentity = (u64, u64);
pub(super) type StageRemap = Option<(PathBuf, PathBuf)>;

pub(super) struct VerifiedTarget {
    pub(super) exec_path: PathBuf,
    pub(super) identity: Option<RawIdentity>,
    pub(super) pinned_file: Option<File>,
    pub(super) stage_remap: StageRemap,
}

struct VerifiedRecord {
    key: PathBuf,
    exec_path: PathBuf,
    identity: Option<RawIdentity>,
    stage_remap: StageRemap,
}

pub(super) fn lookup_verified_target(
    control: &ContainedDirectory,
    artifact_path: &Path,
) -> Result<VerifiedTarget, ()> {
    let bytes = control
        .read_private_file("verified-execs")
        .map_err(|_| ())?;
    let records = parse_verified_table(&bytes).ok_or(())?;
    if let Some((exec_path, identity, stage_remap)) =
        resolve_verified_entry(&records, artifact_path)
    {
        return Ok(VerifiedTarget {
            exec_path,
            identity,
            pinned_file: None,
            stage_remap,
        });
    }
    if std::env::var_os("CRABINARY_RUSTDOC_DOCTEST").as_deref() == Some(OsStr::new("1")) {
        return open_pinned_doctest_target(artifact_path);
    }
    Err(())
}

pub(super) fn open_pinned_doctest_target(artifact_path: &Path) -> Result<VerifiedTarget, ()> {
    if std::env::var_os("CRABINARY_RUSTDOC_DOCTEST").as_deref() != Some(OsStr::new("1")) {
        return Err(());
    }
    let mut file = platform::fs::open_library(artifact_path).map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    platform::fs::ensure_trusted_artifact(artifact_path, &meta).map_err(|_| ())?;
    let identity = platform::artifact::file_identity(&meta)
        .ok()
        .map(|id| (id.device(), id.node()));
    let pid = platform::process::current_process_id();
    match platform::process::process_descriptor_path(pid, &file) {
        Ok(fd_path) => Ok(VerifiedTarget {
            exec_path: fd_path,
            identity,
            pinned_file: Some(file),
            stage_remap: None,
        }),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            stage_doctest_copy(artifact_path, &mut file, identity)
        }
        Err(_) => Err(()),
    }
}

fn open_trusted_doctest_stage_dir() -> Result<(PathBuf, ContainedDirectory), ()> {
    let stage_root = PathBuf::from(std::env::var_os("CRABINARY_CAPTURE_STAGE_DIR").ok_or(())?);
    let parent = stage_root
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or(())?;
    if !directory_allows_execution(&stage_root) || ensure_trusted_temp_parent(parent).is_err() {
        return Err(());
    }
    let stage_dir = ContainedDirectory::open_existing_private(&stage_root).map_err(|_| ())?;
    Ok((stage_root, stage_dir))
}

fn write_doctest_slot_file(
    stage_root: &Path,
    stage_dir: &ContainedDirectory,
    artifact_path: &Path,
    bytes: &[u8],
) -> Result<PathBuf, ()> {
    let seq = DOCTEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let pid = platform::process::current_process_id();
    let slot_name = format!("doctest-{pid}-{seq}");
    let slot_contained = stage_dir.ensure_child(&slot_name).map_err(|_| ())?;
    let name = artifact_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("doctest");
    let _ = slot_contained
        .write_atomic_file(name, bytes)
        .map_err(|_| ())?;
    Ok(stage_root.join(slot_name).join(name))
}

fn stage_doctest_copy(
    artifact_path: &Path,
    source: &mut File,
    identity: Option<RawIdentity>,
) -> Result<VerifiedTarget, ()> {
    let (stage_root, stage_dir) = open_trusted_doctest_stage_dir()?;
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes).map_err(|_| ())?;
    let staged = write_doctest_slot_file(&stage_root, &stage_dir, artifact_path, &bytes)?;
    platform::fs::mark_executable(&staged).map_err(|_| ())?;
    let lock = platform::fs::open_library(&staged).map_err(|_| ())?;
    Ok(VerifiedTarget {
        exec_path: staged,
        identity,
        pinned_file: Some(lock),
        stage_remap: None,
    })
}

pub(super) fn pin_verified_pathname(
    artifact_path: &Path,
    expected_identity: Option<RawIdentity>,
) -> Result<File, ()> {
    let file = platform::fs::open_library(artifact_path).map_err(|_| ())?;
    let current_meta = file.metadata().map_err(|_| ())?;
    platform::fs::ensure_trusted_artifact(artifact_path, &current_meta).map_err(|_| ())?;
    if let Some((expected_dev, expected_ino)) = expected_identity {
        let current_id = platform::artifact::file_identity(&current_meta).map_err(|_| ())?;
        if (current_id.device(), current_id.node()) != (expected_dev, expected_ino) {
            return Err(());
        }
    }
    Ok(file)
}

fn parse_verified_table(bytes: &[u8]) -> Option<Vec<VerifiedRecord>> {
    let mut rest = bytes.strip_prefix(b"VEXEC3\0")?;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (key, after_key) = read_length_prefixed_path(rest)?;
        let (exec_path, after_val) = read_length_prefixed_path(after_key)?;
        let (identity, after_id) = read_optional_identity(after_val)?;
        let (stage_remap, after_remap) = read_optional_remap(after_id)?;
        out.push(VerifiedRecord {
            key,
            exec_path,
            identity,
            stage_remap,
        });
        rest = after_remap;
    }
    Some(out)
}

fn read_optional_remap(bytes: &[u8]) -> Option<(StageRemap, &[u8])> {
    let (&tag, rest) = bytes.split_first()?;
    if tag == 0 {
        return Some((None, rest));
    }
    let (orig, after_orig) = read_length_prefixed_path(rest)?;
    let (staged, after_staged) = read_length_prefixed_path(after_orig)?;
    Some((Some((orig, staged)), after_staged))
}

fn read_length_prefixed_path(bytes: &[u8]) -> Option<(PathBuf, &[u8])> {
    let (len_bytes, tail) = bytes.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_le_bytes(*len_bytes)).ok()?;
    if tail.len() < len {
        return None;
    }
    let (raw_path, rest) = tail.split_at(len);
    Some((platform::fs::decode_path(raw_path)?, rest))
}

fn read_optional_identity(bytes: &[u8]) -> Option<(Option<RawIdentity>, &[u8])>> {
    let (chunk, rest) = bytes.split_first_chunk::<17>()?;
    if chunk[0] == 0 {
        return Some((None, rest));
    }
    let mut dev = [0_u8; 8];
    let mut ino = [0_u8; 8];
    dev.copy_from_slice(&chunk[1..9]);
    ino.copy_from_slice(&chunk[9..17]);
    Some((
        Some((u64::from_le_bytes(dev), u64::from_le_bytes(ino))),
        rest,
    ))
}

fn resolve_verified_entry(
    records: &[VerifiedRecord],
    artifact_path: &Path,
) -> Option<(PathBuf, Option<RawIdentity>, StageRemap)> {
    let cwd = platform::process::working_directory().ok()?;
    let lexical = normalize_lexical_path(&cwd.join(artifact_path));
    if let Some(rec) = records.iter().find(|item| item.key == lexical) {
        return Some((rec.exec_path.clone(), rec.identity, rec.stage_remap.clone()));
    }
    let (parent, name) = (lexical.parent()?, lexical.file_name()?);
    let canon = parent.canonicalize().ok()?.join(name);
    records
        .iter()
        .find(|item| item.key == canon)
        .map(|rec| (rec.exec_path.clone(), rec.identity, rec.stage_remap.clone()))
}
