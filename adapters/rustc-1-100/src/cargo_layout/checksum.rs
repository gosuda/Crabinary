use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crabinary::adapter::SnapshotHash;
use crabinary::error::CrabinaryError;
use rustc_span::{SourceFileHash, SourceFileHashAlgorithm};
use rustix::fs::{Dir, FileType, Mode, OFlags, ResolveFlags, open, openat2};

use super::sources::invalid;

pub(super) fn verify_file(path: &Path, expected: &str) -> Result<(), CrabinaryError> {
    let file =
        File::open(path).map_err(|err| CrabinaryError::io_path("open Cargo input", path, err))?;
    verify_digest(file, path, expected)
}

fn verify_digest(file: File, path: &Path, expected: &str) -> Result<(), CrabinaryError> {
    let digest = SourceFileHash::new(SourceFileHashAlgorithm::Sha256, file)
        .map_err(|err| CrabinaryError::io_path("checksum Cargo input", path, err))?;
    if digest.hash_bytes() != SnapshotHash::from_hex(expected)?.as_bytes() {
        return Err(invalid("Cargo input checksum mismatch"));
    }
    Ok(())
}

type FileChecksums<'a> = BTreeMap<&'a str, &'a str>;

pub(super) fn verify_directory(dir: &Path, locked: &str) -> Result<usize, CrabinaryError> {
    let mut metadata = String::new();
    let (root, files) = package_files(dir, locked, &mut metadata)?;
    let file_count = files.len();
    for (name, digest) in files {
        verify_digest(member(&root, name)?, Path::new(name), digest)?;
    }
    Ok(file_count)
}

pub(super) fn verify_unpacked(dir: &Path, locked: &str) -> Result<(), CrabinaryError> {
    let mut metadata = String::new();
    let (root, mut files) = package_files(dir, locked, &mut metadata)?;
    if files.is_empty() {
        return Err(invalid(
            "unpacked registry package without a .crate requires file checksums",
        ));
    }

    let read_error = |err: rustix::io::Errno| {
        CrabinaryError::io_path("read Cargo source directory", dir, err.into())
    };
    let mut stack = vec![(Dir::read_from(&root).map_err(read_error)?, 0)];
    let mut path = String::new();
    while let Some((entries, prefix)) = stack.last_mut() {
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        let entry = entry.map_err(read_error)?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| invalid("non-UTF-8 Cargo source file name"))?;
        if matches!(name, "." | "..") {
            continue;
        }
        if !matches!(
            entry.file_type(),
            FileType::RegularFile | FileType::Directory | FileType::Unknown
        ) {
            return Err(invalid("unsafe Cargo source entry"));
        }
        path.truncate(*prefix);
        path.push_str(name);
        let bookkeeping = matches!(path.as_str(), ".cargo-ok" | ".cargo-checksum.json");
        let (file, kind) = open_entry(&root, &path)?;
        if kind.is_dir() && !bookkeeping {
            path.push('/');
            stack.push((Dir::new(file).map_err(read_error)?, path.len()));
        } else if !kind.is_file() {
            return Err(invalid("Cargo source input is not a regular file"));
        } else if !bookkeeping {
            let digest = files
                .remove(path.as_str())
                .ok_or_else(|| invalid("unlisted Cargo source file"))?;
            verify_digest(file, Path::new(&path), digest)?;
        }
    }
    if !files.is_empty() {
        return Err(invalid("missing Cargo source file listed in checksums"));
    }
    Ok(())
}

fn package_files<'a>(
    dir: &Path,
    locked: &str,
    metadata: &'a mut String,
) -> Result<(File, FileChecksums<'a>), CrabinaryError> {
    let root = open(
        dir,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|err| CrabinaryError::io_path("open Cargo source directory", dir, err.into()))?;
    member(&root, ".cargo-checksum.json")?
        .read_to_string(metadata)
        .map_err(|err| CrabinaryError::io_path("read Cargo source checksums", dir, err))?;
    let (package, files) = Checksums(metadata)
        .parse()
        .ok_or_else(|| invalid("invalid Cargo source checksum record"))?;
    if SnapshotHash::from_hex(package)? != SnapshotHash::from_hex(locked)? {
        return Err(invalid("Cargo source package does not match Cargo.lock"));
    }
    Ok((root, files))
}

fn member(root: &File, name: &str) -> Result<File, CrabinaryError> {
    if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(invalid("invalid Cargo source file path"));
    }
    let (file, kind) = open_entry(root, name)?;
    if !kind.is_file() {
        return Err(invalid("Cargo source input is not a regular file"));
    }
    Ok(file)
}

fn open_entry(root: &File, name: &str) -> Result<(File, std::fs::FileType), CrabinaryError> {
    let file = File::from(
        openat2(
            root,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| CrabinaryError::InvalidInput {
            context: "Cargo source",
            detail: format!("missing or unsafe Cargo source file: {name}"),
        })?,
    );
    let kind = file
        .metadata()
        .map_err(|_| invalid("cannot inspect Cargo source input"))?
        .file_type();
    Ok((file, kind))
}

/// Accept Cargo's package digest, file map and optional comment. Unsupported encodings
/// must not turn a nested key or a duplicate `package` into origin evidence.
struct Checksums<'a>(&'a str);

impl<'a> Checksums<'a> {
    fn take(&mut self, delimiter: char) -> Option<()> {
        self.0 = self.0.trim_start().strip_prefix(delimiter)?;
        Some(())
    }

    fn string(&mut self) -> Option<&'a str> {
        self.take('"')?;
        let (value, tail) = self.0.split_once('"')?;
        if value.contains('\\') || value.chars().any(char::is_control) {
            return None;
        }
        self.0 = tail;
        Some(value)
    }

    fn files(&mut self) -> Option<FileChecksums<'a>> {
        self.take('{')?;
        let mut files = BTreeMap::new();
        if self.take('}').is_some() {
            return Some(files);
        }
        loop {
            let key = self.string()?;
            self.take(':')?;
            if files.insert(key, self.string()?).is_some() {
                return None;
            }
            if self.take('}').is_some() {
                return files.contains_key("Cargo.toml").then_some(files);
            }
            self.take(',')?;
        }
    }

    fn parse(mut self) -> Option<(&'a str, FileChecksums<'a>)> {
        self.take('{')?;
        let mut package = None;
        let mut files = None;
        let mut comment = false;
        loop {
            let key = self.string()?;
            self.take(':')?;
            match key {
                "files" if files.is_none() => files = Some(self.files()?),
                "package" if package.is_none() => package = Some(self.string()?),
                "$comment" if !comment => {
                    self.string()?;
                    comment = true;
                }
                _ => return None,
            }
            if self.take('}').is_some() {
                return self.0.trim().is_empty().then_some((package?, files?));
            }
            self.take(',')?;
        }
    }
}
