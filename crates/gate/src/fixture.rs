use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use receipt::digest::Digest;

/// A scratch directory that is removed on drop.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "gate-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Writes `bytes` to `name` and returns their digest.
    pub(crate) fn write(&self, name: &str, bytes: &str) -> Digest {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        Digest::of(bytes.as_bytes())
    }

    pub(crate) fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes the source of a generated case and returns its manifest record.
pub(crate) fn case(scratch: &Scratch, directory: &str, id: &str, capability: &str) -> String {
    let digest = scratch.write(&format!("{directory}{id}"), id).to_hex();
    format!(
        r#"{{"capabilities":["{capability}"],"digest":"{digest}","exclusion":null,"id":"{id}","kind":"generated","path":"{id}"}}"#
    )
}

pub(crate) fn population(capability: &str, ids: &[&str]) -> String {
    let cases: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"exclusion":null,"id":"{id}"}}"#))
        .collect();
    format!(
        r#"{{"capability":"{capability}","cases":[{}],"kind":"population","version":1}}"#,
        cases.join(",")
    )
}
