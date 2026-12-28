use std::fs::{self, File};
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;
use receipt::mac::KEY_LEN;

use super::CaptureControl;
use super::stage::{StageAuth, StagedProfiles, stage_verified_copy};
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

fn populate_fixture_profile(profile: &Path) {
    fs::create_dir_all(profile.join("deps")).unwrap();
    fs::create_dir_all(profile.join("incremental/junk")).unwrap();
    fs::create_dir_all(profile.join("assets/nested/deeper")).unwrap();
    fs::write(profile.join("incremental/junk/blob.bin"), b"cache").unwrap();
    fs::write(profile.join("libnative.so"), b"shared-lib").unwrap();
    fs::write(profile.join("deps/libdep.so"), b"dep-shared").unwrap();
    fs::write(profile.join("deps/libskip.rlib"), b"rlib").unwrap();
    fs::write(profile.join("assets/top.txt"), b"top-asset").unwrap();
    fs::write(profile.join("assets/nested/data.txt"), b"mid-asset").unwrap();
    fs::write(profile.join("assets/nested/deeper/leaf.txt"), b"leaf-asset").unwrap();
    let helper = profile.join("helper-tool");
    fs::write(&helper, b"#!/bin/sh\nexit 0\n").unwrap();
    platform::fs::mark_executable(&helper).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let untrusted = profile.join("libgroupwritable.so");
        fs::write(&untrusted, b"untrusted-so").unwrap();
        fs::set_permissions(&untrusted, fs::Permissions::from_mode(0o775)).unwrap();
    }
}

fn verify_staged_slot_contents(slot_dir: &Path) {
    assert_eq!(
        fs::read(slot_dir.join("libnative.so")).unwrap(),
        b"shared-lib"
    );
    assert_eq!(
        fs::read(slot_dir.join("deps/libdep.so")).unwrap(),
        b"dep-shared"
    );
    assert_eq!(
        fs::read(slot_dir.join("assets/top.txt")).unwrap(),
        b"top-asset"
    );
    assert_eq!(
        fs::read(slot_dir.join("assets/nested/data.txt")).unwrap(),
        b"mid-asset"
    );
    assert_eq!(
        fs::read(slot_dir.join("assets/nested/deeper/leaf.txt")).unwrap(),
        b"leaf-asset"
    );
    let helper_meta = fs::metadata(slot_dir.join("helper-tool")).unwrap();
    assert!(platform::artifact::is_executable(&helper_meta));
    #[cfg(unix)]
    assert!(!slot_dir.join("libgroupwritable.so").exists());
    assert!(!slot_dir.join("deps/libskip.rlib").exists());
    assert!(!slot_dir.join("incremental").exists());
}

fn check_staged_copy_mirrors_neighbor_libraries_and_skips_build_caches() {
    let root = unique_dir("stage-layout");
    let profile = root.join("target/debug");
    populate_fixture_profile(&profile);
    let exe_a = profile.join("deps/test_a");
    let exe_b = profile.join("deps/test_b");
    fs::write(&exe_a, b"disk-a").unwrap();
    fs::write(&exe_b, b"disk-b").unwrap();
    let all = vec![
        VerifiedArtifactFile {
            path: exe_a.clone(),
            file: File::open(&exe_a).unwrap(),
            bytes: Vec::from(b"verified-a"),
        },
        VerifiedArtifactFile {
            path: exe_b.clone(),
            file: File::open(&exe_b).unwrap(),
            bytes: Vec::from(b"verified-b"),
        },
    ];
    let stage_dir_path = root.join("stage");
    let stage_handle = ContainedDirectory::open_root(&stage_dir_path).unwrap();
    let _ = platform::fs::make_directory_private(&stage_dir_path);
    let dummy_key = [7_u8; KEY_LEN];
    let auth = StageAuth {
        receipts_dir: &root.join("target/crabinary/receipts"),
        key: &dummy_key,
    };
    let mut profiles = StagedProfiles::default();
    let mut locks = Vec::new();
    let (staged_a, _) = stage_verified_copy(
        &stage_handle,
        &stage_dir_path,
        &all[0],
        &all,
        auth,
        (&mut profiles, &mut locks),
    )
    .unwrap();
    let (staged_b, _) = stage_verified_copy(
        &stage_handle,
        &stage_dir_path,
        &all[1],
        &all,
        auth,
        (&mut profiles, &mut locks),
    )
    .unwrap();
    assert_eq!(staged_a.parent(), staged_b.parent());
    assert_eq!(stage_handle.child_directory_names().unwrap().len(), 1);
    let slot_dir = staged_a.parent().unwrap().parent().unwrap();
    assert_eq!(fs::read(&staged_a).unwrap(), b"verified-a");
    assert_eq!(fs::read(&staged_b).unwrap(), b"verified-b");
    verify_staged_slot_contents(slot_dir);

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
