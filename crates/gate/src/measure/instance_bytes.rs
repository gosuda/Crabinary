//! Streaming whole-file duplication and storage accounting in a trusted,
//! quiescent instance directory. The unit of comparison is the opaque frame.
//! This diagnostic authorizes no reuse.

mod accounting;

use std::fs::{self, DirEntry, Metadata};
use std::io::{self, Read};
use std::path::Path;

use platform::artifact::file_storage;
use receipt::digest::Digest;

#[cfg(test)]
use self::accounting::PhysicalFootprint;
use self::accounting::{Accumulator, Footprint, StorageSample, format_report};
use crate::failure::Failure;

struct CountingReader<R> {
    inner: R,
    bytes: u64,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.bytes = self
            .bytes
            .checked_add(u64::try_from(count).unwrap_or(u64::MAX))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "file size overflow"))?;
        Ok(count)
    }
}

pub(super) fn command(args: &[String]) -> Result<(), Failure> {
    let [path] = args else {
        return Err(Failure::tool(
            "usage: gate measure instance-bytes <snapshot>",
        ));
    };
    let result = measure(Path::new(path))?;
    for line in format_report(&result) {
        println!("{line}");
    }
    Ok(())
}

fn measure(root: &Path) -> Result<Footprint, Failure> {
    let metadata = fs::symlink_metadata(root).map_err(|error| Failure::at(root, error))?;
    if !metadata.is_dir() {
        return Err(Failure::at(root, "expected a snapshot directory"));
    }
    let mut acc = Accumulator::default();
    for entry in fs::read_dir(root).map_err(|error| Failure::at(root, error))? {
        let entry = entry.map_err(|error| Failure::at(root, error))?;
        visit_entry(&mut acc, &entry)?;
    }
    acc.finalize(root)
}

fn visit_entry(acc: &mut Accumulator, entry: &DirEntry) -> Result<(), Failure> {
    let path = entry.path();
    let name_len = validate_name(entry, &path)?;
    let (mut file, expected_len, storage) = open_regular_entry(&path)?;
    acc.check_physical_mode(&path, storage.is_some())?;
    if let Some(sample) = storage
        && acc.record_existing_inode(&path, name_len, u128::from(expected_len), sample)?
    {
        return Ok(());
    }
    let (read_len, digest) = hash_stream(&mut file).map_err(|error| Failure::at(&path, error))?;
    verify_stream_len(&path, read_len, expected_len)?;
    acc.record_new_content(name_len, u128::from(read_len), digest, storage);
    Ok(())
}

fn verify_stream_len(path: &Path, read_len: u64, expected_len: u64) -> Result<(), Failure> {
    if read_len != expected_len {
        return Err(Failure::at(path, "instance file changed during scan"));
    }
    Ok(())
}

fn open_regular_entry(path: &Path) -> Result<(fs::File, u64, Option<StorageSample>), Failure> {
    let link_meta = regular_link_metadata(path)?;
    let file = platform::fs::open_library(path).map_err(|error| Failure::at(path, error))?;
    let (expected_len, storage) = verify_opened_entry(path, &link_meta, &file)?;
    Ok((file, expected_len, storage))
}

fn regular_link_metadata(path: &Path) -> Result<Metadata, Failure> {
    let link_meta = fs::symlink_metadata(path).map_err(|error| Failure::at(path, error))?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return Err(Failure::at(path, "expected a regular file"));
    }
    Ok(link_meta)
}

fn verify_opened_entry(
    path: &Path,
    link_meta: &Metadata,
    file: &fs::File,
) -> Result<(u64, Option<StorageSample>), Failure> {
    let file_meta = file.metadata().map_err(|error| Failure::at(path, error))?;
    if !file_meta.is_file() {
        return Err(Failure::at(path, "expected a regular file"));
    }
    let expected_len = file_meta.len();
    if link_meta.len() != expected_len {
        return Err(Failure::at(path, "instance entry changed during scan"));
    }
    if expected_len == 0 {
        return Err(Failure::at(path, "empty instance file"));
    }
    let storage = read_storage(path, link_meta, &file_meta)?;
    Ok((expected_len, storage))
}

fn validate_name(entry: &DirEntry, path: &Path) -> Result<u128, Failure> {
    let name = entry.file_name();
    let key = name
        .to_str()
        .ok_or_else(|| Failure::at(path, "invalid instance name"))?;
    Digest::from_hex(key).map_err(|error| Failure::at(path, error))?;
    Ok(key.len() as u128)
}

fn read_storage(
    path: &Path,
    link_meta: &Metadata,
    file_meta: &Metadata,
) -> Result<Option<StorageSample>, Failure> {
    let link_storage = optional_storage(path, link_meta)?;
    let file_storage = optional_storage(path, file_meta)?;
    match (link_storage, file_storage) {
        (None, None) => Ok(None),
        (Some(link_s), Some(file_s))
            if link_s.identity == file_s.identity && link_s.links == file_s.links =>
        {
            Ok(Some(file_s))
        }
        (Some(_), Some(_)) => Err(Failure::at(path, "instance entry changed during scan")),
        _ => Err(Failure::at(path, "inconsistent host storage metadata")),
    }
}

fn optional_storage(path: &Path, meta: &Metadata) -> Result<Option<StorageSample>, Failure> {
    match file_storage(meta) {
        Ok(storage) => Ok(Some(StorageSample::from_file_storage(storage))),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(None),
        Err(error) => Err(Failure::at(path, error)),
    }
}

fn hash_stream(reader: impl Read) -> io::Result<(u64, Digest)> {
    let mut counter = CountingReader {
        inner: reader,
        bytes: 0,
    };
    let digest = Digest::from_reader(&mut counter)?;
    Ok((counter.bytes, digest))
}

#[cfg(test)]
mod tests;
