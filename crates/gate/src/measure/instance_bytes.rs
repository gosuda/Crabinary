//! Logical whole-file duplication in a trusted, quiescent instance directory.
//! The unit of comparison is the opaque frame. This diagnostic authorizes no reuse.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use receipt::digest::Digest;

use crate::failure::{Failure, read};

#[derive(Debug, Default, PartialEq, Eq)]
struct Footprint {
    files: usize,
    distinct_files: usize,
    logical_bytes: u128,
    distinct_bytes: u128,
}

pub(super) fn command(args: &[String]) -> Result<(), Failure> {
    let [path] = args else {
        return Err(Failure::tool(
            "usage: gate measure instance-bytes <snapshot>",
        ));
    };
    let result = measure(Path::new(path))?;
    println!("files={}", result.files);
    println!("distinct_files={}", result.distinct_files);
    println!("logical_bytes={}", result.logical_bytes);
    println!("distinct_bytes={}", result.distinct_bytes);
    println!(
        "duplicate_bytes={}",
        result.logical_bytes - result.distinct_bytes
    );
    Ok(())
}

fn measure(root: &Path) -> Result<Footprint, Failure> {
    let metadata = fs::symlink_metadata(root).map_err(|error| Failure::at(root, error))?;
    if !metadata.is_dir() {
        return Err(Failure::at(root, "expected a snapshot directory"));
    }
    let mut seen = BTreeSet::new();
    let mut result = Footprint::default();
    for entry in fs::read_dir(root).map_err(|error| Failure::at(root, error))? {
        let entry = entry.map_err(|error| Failure::at(root, error))?;
        let (size, digest) = frame(&entry)?;
        result.files += 1;
        result.logical_bytes += size;
        if seen.insert((size, digest)) {
            result.distinct_bytes += size;
        }
    }
    if result.files == 0 {
        return Err(Failure::at(root, "empty instance snapshot"));
    }
    result.distinct_files = seen.len();
    Ok(result)
}

fn frame(entry: &fs::DirEntry) -> Result<(u128, Digest), Failure> {
    let path = entry.path();
    let kind = entry
        .file_type()
        .map_err(|error| Failure::at(&path, error))?;
    if !kind.is_file() {
        return Err(Failure::at(&path, "expected a regular file"));
    }
    let name = entry.file_name();
    let key = name
        .to_str()
        .ok_or_else(|| Failure::at(&path, "invalid instance name"))?;
    Digest::from_hex(key).map_err(|error| Failure::at(&path, error))?;
    let bytes = read(&path)?;
    if bytes.is_empty() {
        return Err(Failure::at(&path, "empty instance file"));
    }
    Ok((bytes.len() as u128, Digest::of(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::{Footprint, command, measure};
    use crate::fixture::Scratch;

    #[test]
    fn counts_each_distinct_frame_once() {
        check_distinct_frames();
    }

    fn check_distinct_frames() {
        let scratch = Scratch::new();
        scratch.write(&"0".repeat(64), "abc");
        scratch.write(&"1".repeat(64), "abd");
        scratch.write(&"2".repeat(64), "abc");
        scratch.write(&"3".repeat(64), "abc");
        scratch.write(&"4".repeat(64), "x");
        let expected = Footprint {
            files: 5,
            distinct_files: 3,
            logical_bytes: 13,
            distinct_bytes: 7,
        };
        assert_eq!(measure(scratch.path()).unwrap(), expected);
    }

    #[test]
    fn rejects_incomplete_snapshots() {
        check_incomplete();
    }

    fn check_incomplete() {
        let scratch = Scratch::new();
        assert_eq!(command(&[]).unwrap_err().code, 2);
        assert!(measure(scratch.path()).is_err());
        scratch.write(&"a".repeat(64), "ok");
        scratch.write(".tmp-instance", "partial");
        assert!(measure(scratch.path()).is_err());
        let empty = Scratch::new();
        empty.write(&"b".repeat(64), "");
        assert!(measure(empty.path()).is_err());
    }

    #[test]
    fn rejects_nested_directories() {
        check_directory();
    }

    fn check_directory() {
        let scratch = Scratch::new();
        scratch.write(&format!("{}/child", "a".repeat(64)), "data");
        assert!(measure(scratch.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_entries() {
        check_link();
    }

    #[cfg(unix)]
    fn check_link() {
        let scratch = Scratch::new();
        let original = "a".repeat(64);
        scratch.write(&original, "bytes");
        let link = scratch.path().join("b".repeat(64));
        std::os::unix::fs::symlink(original, link).unwrap();
        assert!(measure(scratch.path()).is_err());
    }
}
