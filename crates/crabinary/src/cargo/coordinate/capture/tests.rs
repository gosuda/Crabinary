use std::fs::{self, File};
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;

use super::CaptureControl;
use super::stage::ProfileStageCache;
use crate::cargo::verify::VerifiedArtifactFile;

fn unique_dir(tag: &str) -> PathBuf {
    let root = crate::receipt_auth::select_trusted_temp_root(
        None,
        &std::env::current_dir().unwrap(),
        true,
    )
    .unwrap();
    let dir = root.join(format!(
        "crab-capture-unit-{tag}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let _ = platform::fs::make_directory_private(&dir);
    dir
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(path: &Path, mode: u32) {
    let _ = (path, mode);
}

fn populate_profile_neighbors(profile: &Path) {
    fs::create_dir_all(profile.join("deps")).unwrap();
    fs::create_dir_all(profile.join("incremental/junk")).unwrap();
    fs::create_dir_all(profile.join("assets/nested/deeper")).unwrap();
    fs::write(profile.join("incremental/junk/blob.bin"), b"cache").unwrap();
    fs::write(profile.join("libnative.so"), b"shared-lib").unwrap();
    set_mode(&profile.join("libnative.so"), 0o644);
    fs::write(profile.join("deps/libdep.so"), b"dep-shared").unwrap();
    set_mode(&profile.join("deps/libdep.so"), 0o644);
    fs::write(profile.join("deps/libskip.rlib"), b"rlib").unwrap();
    fs::write(profile.join("assets/top.txt"), b"top-asset").unwrap();
    set_mode(&profile.join("assets/top.txt"), 0o644);
    fs::write(profile.join("assets/nested/data.txt"), b"nested-asset").unwrap();
    set_mode(&profile.join("assets/nested/data.txt"), 0o644);
    fs::write(
        profile.join("assets/nested/deeper/leaf.txt"),
        b"deeper-asset",
    )
    .unwrap();
    set_mode(&profile.join("assets/nested/deeper/leaf.txt"), 0o644);

    let helper = profile.join("helper.sh");
    fs::write(&helper, "#!/bin/sh\nprintf 'helper-ok'\n").unwrap();
    set_mode(&helper, 0o755);

    let untrusted = profile.join("libuntrusted.so");
    fs::write(&untrusted, b"group-writable-evil").unwrap();
    set_mode(&untrusted, 0o775);
}

fn check_staged_copy_mirrors_neighbor_libraries_and_skips_build_caches() {
    let root = unique_dir("stage-layout");
    let profile = root.join("target/debug");
    populate_profile_neighbors(&profile);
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
    let mut cache = ProfileStageCache::new(&stage_handle, &stage_dir_path);
    let staged = cache
        .stage_verified_copy(&item, std::slice::from_ref(&item), &mut locks)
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
    assert_eq!(
        fs::read(slot_dir.join("assets/nested/data.txt")).unwrap(),
        b"nested-asset"
    );
    assert_eq!(
        fs::read(slot_dir.join("assets/nested/deeper/leaf.txt")).unwrap(),
        b"deeper-asset"
    );
    assert!(!slot_dir.join("deps/libskip.rlib").exists());
    assert!(!slot_dir.join("incremental").exists());
    #[cfg(unix)]
    {
        assert!(!slot_dir.join("libuntrusted.so").exists());
        let helper_out = std::process::Command::new(slot_dir.join("helper.sh"))
            .output()
            .unwrap();
        assert!(helper_out.status.success());
        assert_eq!(helper_out.stdout, b"helper-ok");
    }

    verify_control_lifecycle(&root);
    drop(locks);
    let _ = fs::remove_dir_all(&root);
}

fn verify_control_lifecycle(root: &Path) {
    let mut ctrl =
        CaptureControl::start(Some(&root.join("store")), &root.join("target"), false).unwrap();
    let ctrl_path = ctrl.dir_path().to_path_buf();
    let stg_path = ctrl.stage_dir_path().to_path_buf();
    ctrl.release().unwrap();
    drop(ctrl);
    assert!(!ctrl_path.exists());
    assert!(!stg_path.exists());
}

#[test]
fn staged_copy_mirrors_neighbor_libraries_and_skips_build_caches() {
    check_staged_copy_mirrors_neighbor_libraries_and_skips_build_caches();
}

fn total_regular_bytes(dir: &Path) -> u64 {
    let mut sum = 0;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            sum += total_regular_bytes(&path);
        } else if meta.is_file() {
            sum += meta.len();
        }
    }
    sum
}

fn check_sibling_test_executables_share_single_staged_profile() {
    let root = unique_dir("stage-dedup");
    let deps_dir = root.join("target/debug/deps");
    fs::create_dir_all(&deps_dir).unwrap();
    let payload_size = 64 * 1024;
    let mut items = Vec::new();
    for idx in 0..6_u8 {
        let path = deps_dir.join(format!("integ_test_{idx}"));
        let bytes = vec![b'A' + idx; payload_size];
        fs::write(&path, &bytes).unwrap();
        set_mode(&path, 0o775);
        items.push(VerifiedArtifactFile {
            file: File::open(&path).unwrap(),
            path,
            bytes,
        });
    }
    let stage_dir_path = root.join("stage");
    let stage_handle = ContainedDirectory::open_root(&stage_dir_path).unwrap();
    let _ = platform::fs::make_directory_private(&stage_dir_path);
    let mut locks = Vec::new();
    let mut cache = ProfileStageCache::new(&stage_handle, &stage_dir_path);
    let mut staged_paths = Vec::new();
    for item in &items {
        staged_paths.push(cache.stage_verified_copy(item, &items, &mut locks).unwrap());
    }
    assert_eq!(stage_handle.child_directory_names().unwrap().len(), 1);
    let expected_one_copy = u64::try_from(items.len() * payload_size).unwrap();
    assert_eq!(total_regular_bytes(&stage_dir_path), expected_one_copy);
    for (idx, staged) in staged_paths.iter().enumerate() {
        assert_eq!(fs::read(staged).unwrap(), items[idx].bytes);
    }
    drop(locks);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sibling_test_executables_share_single_staged_profile_without_quadratic_copies() {
    check_sibling_test_executables_share_single_staged_profile();
}
