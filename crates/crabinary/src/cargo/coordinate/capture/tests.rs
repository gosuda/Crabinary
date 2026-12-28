use std::fs::{self, File};
use std::path::PathBuf;

use platform::fs::ContainedDirectory;

use super::CaptureControl;
use super::stage::stage_verified_copy;
use crate::cargo::verify::VerifiedArtifactFile;

fn unique_dir(tag: &str) -> PathBuf {
    let dir = platform::fs::temporary_root().unwrap().join(format!(
        "crab-capture-unit-{tag}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let _ = platform::fs::make_directory_private(&dir);
    dir
}

fn check_staged_copy_mirrors_neighbor_libraries_and_skips_build_caches() {
    let root = unique_dir("stage-layout");
    let profile = root.join("target/debug");
    fs::create_dir_all(profile.join("deps")).unwrap();
    fs::create_dir_all(profile.join("incremental/junk")).unwrap();
    fs::write(profile.join("incremental/junk/blob.bin"), b"cache").unwrap();
    fs::write(profile.join("libnative.so"), b"shared-lib").unwrap();
    fs::write(profile.join("deps/libdep.so"), b"dep-shared").unwrap();
    fs::write(profile.join("deps/libskip.rlib"), b"rlib").unwrap();
    let exe_path = profile.join("app");
    fs::write(&exe_path, b"disk-bytes").unwrap();
    let item = VerifiedArtifactFile {
        path: exe_path.clone(),
        file: File::open(&exe_path).unwrap(),
        bytes: Vec::from(b"verified-exe-bytes"),
    };
    let stage_dir_path = root.join("stage");
    let stage_handle = ContainedDirectory::open_root(&stage_dir_path).unwrap();
    let _ = platform::fs::make_directory_private(&stage_dir_path);
    let mut locks = Vec::new();
    let staged = stage_verified_copy(
        &stage_handle,
        &stage_dir_path,
        0,
        &item,
        std::slice::from_ref(&item),
        &mut locks,
    )
    .unwrap();
    let slot_dir = staged.parent().unwrap().to_path_buf();
    assert_eq!(fs::read(&staged).unwrap(), b"verified-exe-bytes");
    assert_eq!(
        fs::read(slot_dir.join("libnative.so")).unwrap(),
        b"shared-lib"
    );
    assert_eq!(
        fs::read(slot_dir.join("deps/libdep.so")).unwrap(),
        b"dep-shared"
    );
    assert!(!slot_dir.join("deps/libskip.rlib").exists());
    assert!(!slot_dir.join("incremental").exists());

    let mut ctrl =
        CaptureControl::start(Some(&root.join("store")), &root.join("target"), false).unwrap();
    let ctrl_path = ctrl.dir_path().to_path_buf();
    let stg_path = ctrl.stage_dir_path().to_path_buf();
    ctrl.release().unwrap();
    drop(ctrl);
    assert!(!ctrl_path.exists());
    assert!(!stg_path.exists());
    drop(locks);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn staged_copy_mirrors_neighbor_libraries_and_skips_build_caches() {
    check_staged_copy_mirrors_neighbor_libraries_and_skips_build_caches();
}
