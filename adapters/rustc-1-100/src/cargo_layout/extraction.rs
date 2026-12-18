use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Write};
use std::mem::DropGuard;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crabinary::error::CrabinaryError;
use rustix::fs::{
    CWD, FlockOperation, Mode, OFlags, RenameFlags, ResolveFlags, flock, openat2, renameat_with,
};

use super::sources::invalid;

pub(super) fn extract_cached_crate(
    index_src_dir: &Path,
    crate_archive: &Path,
    dir_name: &str,
) -> Result<(), CrabinaryError> {
    let archive = File::from(
        openat2(
            CWD,
            crate_archive,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|err| CrabinaryError::io_path("open crate archive", crate_archive, err.into()))?,
    );
    if !archive
        .metadata()
        .map_err(|err| CrabinaryError::io_path("inspect crate archive", crate_archive, err))?
        .is_file()
    {
        return Err(invalid("crate archive is not a regular file"));
    }
    let _lock = extraction_lock(index_src_dir)?;
    let target = index_src_dir.join(dir_name);
    if matches!(package_state(&target)?, PackageState::Complete) {
        return Ok(());
    }

    let stage = claim_sibling(index_src_dir, "extract", |dir| {
        DirBuilder::new().mode(0o700).create(dir)
    })?;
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
    check_members(&prepared)?;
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
        PackageState::Complete => return Ok(()),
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
        if let Err(err) = fs::create_dir(dir)
            && (err.kind() != ErrorKind::AlreadyExists || !directory_exists(dir)?)
        {
            return Err(CrabinaryError::io_path("create registry src dir", dir, err));
        }
    }
    let path = index.join(".crabinary-extract.lock");
    let file = File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().cast_signed())
        .open(&path)
        .map_err(|err| CrabinaryError::io_path("open crate extract lock", &path, err))?;
    if !file
        .metadata()
        .map_err(|err| CrabinaryError::io_path("inspect crate extract lock", &path, err))?
        .is_file()
    {
        return Err(invalid("crate extract lock is not a regular file"));
    }
    flock(&file, FlockOperation::LockExclusive)
        .map_err(|err| CrabinaryError::io_path("lock crate extraction", &path, err.into()))?;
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

fn check_members(dir: &Path) -> Result<(), CrabinaryError> {
    let inspect = |err| CrabinaryError::io_path("inspect extracted crate", dir, err);
    for entry in fs::read_dir(dir).map_err(inspect)? {
        let entry = entry.map_err(inspect)?;
        let kind = entry.file_type().map_err(inspect)?;
        if kind.is_dir() {
            check_members(&entry.path())?;
        } else if !kind.is_file() {
            return Err(invalid("crate contains a link or special file"));
        }
    }
    Ok(())
}
