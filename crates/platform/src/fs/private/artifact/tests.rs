use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use super::super::directory_allows_execution;
use super::{
    ensure_trusted_artifact, ensure_trusted_temp_parent, is_trusted_ancestor_owner,
    verify_private_neighbor_file,
};

fn check_group_and_world_writable_artifact_directories_are_rejected() {
    let base = std::env::temp_dir().join(format!(
        "platform-trusted-artifact-{}",
        crate::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&base);
    let out_dir = base.join("target/debug");
    fs::create_dir_all(&out_dir).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(base.join("target"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let bin = out_dir.join("app");
    fs::write(&bin, b"elf").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let meta = fs::metadata(&bin).unwrap();
    ensure_trusted_artifact(&bin, &meta).unwrap();
    ensure_trusted_temp_parent(&base).unwrap();

    fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o775)).unwrap();
    let group_err = ensure_trusted_artifact(&bin, &meta).unwrap_err();
    let non_sticky_temp_err = ensure_trusted_temp_parent(&out_dir).unwrap_err();
    verify_private_neighbor_file(&bin, &meta).unwrap();

    let bad_lib = out_dir.join("libgroup.so");
    fs::write(&bad_lib, b"so").unwrap();
    fs::set_permissions(&bad_lib, fs::Permissions::from_mode(0o775)).unwrap();
    let bad_meta = fs::metadata(&bad_lib).unwrap();
    let neighbor_err = verify_private_neighbor_file(&bad_lib, &bad_meta).unwrap_err();

    fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o777)).unwrap();
    let world_err = ensure_trusted_artifact(&bin, &meta).unwrap_err();
    let _ = fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o755));
    let _ = fs::remove_dir_all(&base);
    assert_eq!(group_err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        non_sticky_temp_err.kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(neighbor_err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(world_err.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn world_writable_artifact_directory_is_rejected() {
    check_group_and_world_writable_artifact_directories_are_rejected();
}

fn check_unmapped_non_system_ancestors_and_noexec_mounts_are_rejected() {
    let overflow = Some(65_534);
    assert!(is_trusted_ancestor_owner(
        Path::new("/"),
        65_534,
        0o755,
        1000,
        overflow
    ));
    assert!(is_trusted_ancestor_owner(
        Path::new("/home"),
        65_534,
        0o755,
        1000,
        overflow
    ));
    assert!(is_trusted_ancestor_owner(
        Path::new("/tmp"),
        65_534,
        0o1777,
        1000,
        overflow
    ));
    assert!(!is_trusted_ancestor_owner(
        Path::new("/tmp"),
        65_534,
        0o0777,
        1000,
        overflow
    ));
    assert!(!is_trusted_ancestor_owner(
        Path::new("/tmp/peer"),
        65_534,
        0o755,
        1000,
        overflow
    ));
    assert!(!is_trusted_ancestor_owner(
        Path::new("/home/peer"),
        65_534,
        0o755,
        1000,
        overflow
    ));
    assert!(directory_allows_execution(&std::env::temp_dir()));
    #[cfg(target_os = "linux")]
    if Path::new("/dev/shm").is_dir()
        && let Ok(info) = fs::read_to_string("/proc/self/mountinfo")
        && info
            .lines()
            .any(|line| line.contains(" /dev/shm ") && line.contains("noexec"))
    {
        assert!(!directory_allows_execution(Path::new("/dev/shm")));
    }
}

#[test]
fn unmapped_non_system_ancestors_are_rejected() {
    check_unmapped_non_system_ancestors_and_noexec_mounts_are_rejected();
}
