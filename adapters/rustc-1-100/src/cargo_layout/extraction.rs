use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Seek, Write};
use std::mem::DropGuard;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crabinary_engine::error::CrabinaryError;
use rustix::fs::{CWD, FlockOperation, RenameFlags, ResolveFlags, flock, renameat_with};

use super::checksum;
use super::sources::invalid;

pub(super) fn extract_cached_crate(
    index_src_dir: &Path,
    crate_archive: &Path,
    mut archive: File,
    dir_name: &str,
) -> Result<(), CrabinaryError> {
    archive.rewind().map_err(|err| {
        CrabinaryError::io_path("rewind verified crate archive", crate_archive, err)
    })?;
    let _lock = extraction_lock(index_src_dir)?;
    let target = index_src_dir.join(dir_name);
    let scratch = match package_state(&target)? {
        PackageState::Complete => {
            let path = std::env::temp_dir();
            Some(fs::canonicalize(&path).map_err(|err| {
                CrabinaryError::io_path("resolve extraction scratch directory", &path, err)
            })?)
        }
        PackageState::Missing | PackageState::Interrupted => None,
    };
    let stage = claim_sibling(
        scratch.as_deref().unwrap_or(index_src_dir),
        "extract",
        |dir| DirBuilder::new().mode(0o700).create(dir),
    )?;
    let _cleanup = DropGuard::new(&stage, |dir| {
        let _ = fs::remove_dir_all(dir);
    });
    let output = Command::new("/bin/tar")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(archive)
        .args(["-xzf", "-", "-C"])
        .arg(&stage)
        .args(["--no-same-owner", "--no-same-permissions", "--", dir_name])
        .output()
        .map_err(|err| CrabinaryError::io_path("run /bin/tar", crate_archive, err))?;
    if !output.status.success() {
        return Err(CrabinaryError::Process {
            program: "/bin/tar".to_owned(),
            detail: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    let prepared = stage.join(dir_name);
    if !directory_exists(&prepared)? {
        return Err(invalid("archive has no package directory"));
    }
    let members = check_members(&prepared)?;
    if scratch.is_some() {
        return checksum::verify_extracted(&target, &prepared, members);
    }
    let marker = prepared.join(".cargo-ok");
    File::create_new(&marker)
        .and_then(|mut file| {
            file.write_all(br#"{"v":1}"#)?;
            file.sync_all()
        })
        .map_err(|err| CrabinaryError::io_path("write .cargo-ok", &marker, err))?;

    let install = |from: &Path, to: &Path| {
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
    };
    let previous = match package_state(&target)? {
        PackageState::Complete => return checksum::verify_extracted(&target, &prepared, members),
        PackageState::Missing => None,
        PackageState::Interrupted => Some(claim_sibling(index_src_dir, "interrupted", |dir| {
            install(&target, dir)
        })?),
    };
    if let Err(err) = install(&prepared, &target) {
        if let Some(saved) = previous {
            install(&saved, &target).map_err(|restore| {
                CrabinaryError::io_path(
                    "restore interrupted crate from quarantine",
                    &saved,
                    restore,
                )
            })?;
        }
        return Err(CrabinaryError::io_path(
            "publish registry crate",
            &target,
            err,
        ));
    }
    Ok(())
}

fn extraction_lock(index: &Path) -> Result<File, CrabinaryError> {
    let src = index
        .parent()
        .ok_or_else(|| invalid("missing registry src path"))?;
    for dir in [src, index] {
        if !directory_exists(dir)?
            && let Err(err) = fs::create_dir(dir)
            && (err.kind() != ErrorKind::AlreadyExists || !directory_exists(dir)?)
        {
            return Err(CrabinaryError::io_path("create registry src dir", dir, err));
        }
    }
    let file = checksum::source_root(index, ResolveFlags::NO_SYMLINKS)?;
    flock(&file, FlockOperation::LockExclusive)
        .map_err(|err| CrabinaryError::io_path("lock crate extraction", index, err.into()))?;
    Ok(file)
}

fn directory_exists(path: &Path) -> Result<bool, CrabinaryError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(invalid("expected a registry directory, not a link or file")),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(CrabinaryError::io_path(
            "inspect registry directory",
            path,
            err,
        )),
    }
}

enum PackageState {
    Missing,
    Interrupted,
    Complete,
}

fn package_state(dir: &Path) -> Result<PackageState, CrabinaryError> {
    if !directory_exists(dir)? {
        return Ok(PackageState::Missing);
    }
    let marker = dir.join(".cargo-ok");
    match fs::symlink_metadata(&marker) {
        Ok(meta) if meta.is_file() => Ok(PackageState::Complete),
        Ok(_) => Err(invalid(".cargo-ok is not a regular file")),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(PackageState::Interrupted),
        Err(err) => Err(CrabinaryError::io_path("inspect .cargo-ok", &marker, err)),
    }
}

fn claim_sibling(
    parent: &Path,
    role: &str,
    claim: impl Fn(&Path) -> io::Result<()>,
) -> Result<PathBuf, CrabinaryError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".crabinary-{role}-{}-{seq}", std::process::id()));
        match claim(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(CrabinaryError::io_path(
                    "reserve extraction path",
                    &path,
                    err,
                ));
            }
        }
    }
}

fn check_members(dir: &Path) -> Result<usize, CrabinaryError> {
    let inspect = |err| CrabinaryError::io_path("inspect extracted crate", dir, err);
    let mut members = 0;
    for entry in fs::read_dir(dir).map_err(inspect)? {
        let entry = entry.map_err(inspect)?;
        let kind = entry.file_type().map_err(inspect)?;
        members += 1;
        if kind.is_dir() {
            members += check_members(&entry.path())?;
        } else if !kind.is_file() {
            return Err(invalid("crate contains a link or special file"));
        }
    }
    Ok(members)
}
