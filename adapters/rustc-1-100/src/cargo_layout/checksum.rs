use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crabinary::adapter::SnapshotHash;
use crabinary::error::CrabinaryError;
use rustc_span::{SourceFileHash, SourceFileHashAlgorithm};
use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};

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

pub(super) fn verify_directory(dir: &Path, locked: &str) -> Result<usize, CrabinaryError> {
    let root = open(
        dir,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| CrabinaryError::io_path("open Cargo source directory", dir, err.into()))?;
    let member = |name: &str| -> Result<File, CrabinaryError> {
        if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(invalid("invalid Cargo source file path"));
        }
        let file = File::from(
            openat2(
                &root,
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
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(invalid("Cargo source input is not a regular file"));
        }
        Ok(file)
    };

    let mut metadata = String::new();
    member(".cargo-checksum.json")?
        .read_to_string(&mut metadata)
        .map_err(|err| CrabinaryError::io_path("read Cargo source checksums", dir, err))?;
    let (package, files) = Checksums(&metadata)
        .parse()
        .ok_or_else(|| invalid("invalid Cargo source checksum record"))?;
    if SnapshotHash::from_hex(package)? != SnapshotHash::from_hex(locked)? {
        return Err(invalid("Cargo source package does not match Cargo.lock"));
    }
    let file_count = files.len();
    for (name, digest) in files {
        verify_digest(member(name)?, Path::new(name), digest)?;
    }
    Ok(file_count)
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

    fn files(&mut self) -> Option<BTreeMap<&'a str, &'a str>> {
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

    fn parse(mut self) -> Option<(&'a str, BTreeMap<&'a str, &'a str>)> {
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
