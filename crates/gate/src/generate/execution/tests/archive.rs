use std::process::Command;

use crate::fixture::Scratch;

use super::LOCK;

pub(super) fn pack_crate_archive(scratch: &Scratch) {
    let crates = scratch.path().join("corpus/crates");
    std::fs::create_dir_all(&crates).unwrap();
    std::fs::create_dir_all(scratch.path().join("corpus/vendor")).unwrap();
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(crates.join("mini-0.1.0.crate"))
        .arg("-C")
        .arg(scratch.path().join("source"))
        .arg("mini-0.1.0")
        .status()
        .unwrap();
    assert!(packed.success());
    scratch.write("corpus/locks/mini-0.1.0.lock", LOCK);
}
