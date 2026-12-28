use std::fs::{self, File};
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;

use super::CaptureControl;
use super::stage::ProfileStager;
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

fn dir_total_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0_u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            total += dir_total_bytes(&path);
        } else if meta.is_file() {
            total += meta.len();
        }
    }
    total
}

fn chmod_unix(path: &Path, octal_mode: &str) {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("chmod")
            .args([octal_mode, &path.to_string_lossy()])
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[cfg(not(unix))]
    let _ = (path, octal_mode);
}

fn populate_stage_layout_fixture(profile: &Path) {
    fs::create_dir_all(profile.join("deps")).unwrap();
    fs::create_dir_all(profile.join("assets/nested/deep")).unwrap();
    fs::create_dir_all(profile.join("incremental/junk")).unwrap();
    chmod_unix(profile.parent().unwrap(), "0755");
    chmod_unix(profile, "0755");
    chmod_unix(&profile.join("deps"), "0755");
    chmod_unix(&profile.join("assets"), "0755");
    chmod_unix(&profile.join("assets/nested"), "0755");
    chmod_unix(&profile.join("assets/nested/deep"), "0755");
    fs::write(profile.join("incremental/junk/blob.bin"), b"cache").unwrap();
    fs::write(profile.join("libnative.so"), b"shared-lib").unwrap();
    chmod_unix(&profile.join("libnative.so"), "0644");
    fs::write(profile.join("deps/libdep.so"), b"dep-shared").unwrap();
    chmod_unix(&profile.join("deps/libdep.so"), "0644");
    fs::write(profile.join("deps/libuntrusted.so"), b"evil-shared").unwrap();
    chmod_unix(&profile.join("deps/libuntrusted.so"), "0664");
    fs::write(profile.join("assets/nested/data.txt"), b"nested-asset").unwrap();
    chmod_unix(&profile.join("assets/nested/data.txt"), "0644");
    fs::write(profile.join("assets/nested/deep/leaf.txt"), b"deep-leaf").unwrap();
    chmod_unix(&profile.join("assets/nested/deep/leaf.txt"), "0644");
    fs::write(
        profile.join("helper-tool"),
        b"#!/bin/sh\nprintf helper-ok\n",
    )
    .unwrap();
    chmod_unix(&profile.join("helper-tool"), "0755");
    fs::write(profile.join("deps/libskip.rlib"), b"rlib").unwrap();
}

fn build_multi_exe_items(profile: &Path) -> Vec<VerifiedArtifactFile> {
    let payload = vec![b'X'; 64 * 1024];
    let mut items = Vec::new();
    for idx in 0..6 {
        let exe_path = profile.join("deps").join(format!("test_bin_{idx}"));
        fs::write(&exe_path, b"disk-placeholder").unwrap();
        chmod_unix(&exe_path, "0755");
        items.push(VerifiedArtifactFile {
            file: File::open(&exe_path).unwrap(),
            path: exe_path,
            bytes: payload.clone(),
        });
    }
    items
}

fn assert_staged_neighbors_and_helper(slot_dir: &Path) {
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
        fs::read(slot_dir.join("assets/nested/deep/leaf.txt")).unwrap(),
        b"deep-leaf"
    );
    assert!(!slot_dir.join("deps/libskip.rlib").exists());
    assert!(!slot_dir.join("incremental").exists());
    #[cfg(unix)]
    {
        assert!(!slot_dir.join("deps/libuntrusted.so").exists());
        let out = std::process::Command::new(slot_dir.join("helper-tool"))
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"helper-ok");
    }
}

fn check_staged_copy_mirrors_neighbor_libraries_and_skips_build_caches() {
    let root = unique_dir("stage-layout");
    let profile = root.join("target/debug");
    populate_stage_layout_fixture(&profile);
    let items = build_multi_exe_items(&profile);

    let stage_dir_path = root.join("stage");
    let stage_handle = ContainedDirectory::open_root(&stage_dir_path).unwrap();
    let _ = platform::fs::make_directory_private(&stage_dir_path);
    let mut locks = Vec::new();
    let mut stager = ProfileStager::new(&stage_handle, &stage_dir_path, &items);
    let mut staged_paths = Vec::new();
    for (slot, item) in items.iter().enumerate() {
        staged_paths.push(stager.stage_verified_copy(slot, item, &mut locks).unwrap());
    }
    let slot_dir = staged_paths[0].parent().unwrap().parent().unwrap();
    for staged in &staged_paths {
        assert_eq!(staged.parent().unwrap().parent().unwrap(), slot_dir);
        assert_eq!(fs::read(staged).unwrap().len(), 64 * 1024);
    }
    let total_staged = dir_total_bytes(&stage_dir_path);
    assert!(
        total_staged < 512 * 1024,
        "expected O(N) staged bytes (<512 KiB), got {total_staged}"
    );
    assert_staged_neighbors_and_helper(slot_dir);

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
