//! Integration tests for no-follow directory containment (`ContainedDirectory`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use platform::fs::ContainedDirectory;
#[cfg(unix)]
use platform::fs::symlink;

fn unique_test_dir(tag: &str) -> io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "platform-nofollow-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(unix)]
fn prepare_victim(root: &Path) -> io::Result<PathBuf> {
    let victim = root.join("victim");
    fs::create_dir_all(victim.join("sub"))?;
    fs::write(victim.join("secret.txt"), b"intact")?;
    fs::write(victim.join("sub/deep.txt"), b"deep")?;
    Ok(victim)
}

#[cfg(unix)]
fn check_root_and_child_symlinks_rejected(root: &Path, victim: &Path) -> io::Result<PathBuf> {
    let link_root = root.join("link-root");
    symlink(victim, &link_root)?;
    assert!(ContainedDirectory::open_root(&link_root).is_err());

    let safe_root = root.join("safe");
    let dir = ContainedDirectory::open_root(&safe_root)?;
    symlink(victim, &safe_root.join("evil-child"))?;
    assert!(dir.open_child("evil-child").is_err());
    assert!(dir.ensure_child("evil-child").is_err());
    Ok(safe_root)
}

#[cfg(unix)]
fn check_sweep_unlinks_inner_symlinks_without_following(
    safe_root: &Path,
    victim: &Path,
) -> io::Result<()> {
    let dir = ContainedDirectory::open_root(safe_root)?;
    let box_dir = dir.ensure_child("box")?;
    let _lock = box_dir.open_private_file("lock")?;
    symlink(&victim.join("secret.txt"), &safe_root.join("box/bad-lock"))?;
    assert!(box_dir.open_private_file("bad-lock").is_err());
    assert!(box_dir.read_private_file("bad-lock").is_err());
    symlink(victim, &safe_root.join("box/escape-dir"))?;
    fs::create_dir_all(safe_root.join("box/real-sub"))?;
    fs::write(safe_root.join("box/real-sub/f.bin"), b"1")?;

    box_dir.remove_children_except(Some("lock"));

    assert!(safe_root.join("box/lock").is_file());
    assert!(!safe_root.join("box/real-sub").exists());
    assert!(fs::symlink_metadata(safe_root.join("box/escape-dir")).is_err());
    assert!(victim.join("secret.txt").is_file());
    assert!(victim.join("sub/deep.txt").is_file());
    Ok(())
}

#[cfg(unix)]
fn check_shared_and_owner_writable_modes_preserved(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let shared_parent = root.join("shared");
    fs::create_dir_all(&shared_parent)?;
    fs::set_permissions(&shared_parent, fs::Permissions::from_mode(0o755))?;
    let root_handle = ContainedDirectory::open_root(root)?;
    let shared = root_handle.ensure_shared_child("shared")?;
    assert_eq!(
        fs::metadata(&shared_parent)?.permissions().mode() & 0o777,
        0o755
    );
    let receipts_path = shared_parent.join("receipts");
    fs::create_dir_all(&receipts_path)?;
    fs::set_permissions(&receipts_path, fs::Permissions::from_mode(0o755))?;
    let _receipts = shared.ensure_owner_writable_child("receipts")?;
    assert_eq!(
        fs::metadata(&receipts_path)?.permissions().mode() & 0o777,
        0o755
    );
    let _reopened = ContainedDirectory::open_existing_owner_writable(&receipts_path)?;
    Ok(())
}

#[cfg(windows)]
fn prepare_windows_shared_temp_root(root: &Path) -> io::Result<PathBuf> {
    let shared = root.join("shared-temp");
    fs::create_dir_all(&shared)?;
    let status = std::process::Command::new("icacls.exe")
        .arg(&shared)
        .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
        .status()?;
    assert!(status.success());
    Ok(shared)
}

#[cfg(windows)]
fn check_windows_private_child_strips_inherited_aces(root: &Path) -> io::Result<()> {
    let shared = prepare_windows_shared_temp_root(root)?;
    let cap = ContainedDirectory::create_new_private_child(&shared, "crab-cap")?;
    let _ = cap.write_atomic_file("allow", b"1")?;
    let _reopened = ContainedDirectory::open_existing_private(&shared.join("crab-cap"))?;
    let loosen = std::process::Command::new("icacls.exe")
        .arg(shared.join("crab-cap"))
        .args(["/grant", "*S-1-1-0:(RX)"])
        .status()?;
    assert!(loosen.success());
    assert!(ContainedDirectory::open_existing_private(&shared.join("crab-cap")).is_err());
    Ok(())
}

fn check_portable_private_files_and_atomic_writes(root: &Path) -> io::Result<()> {
    let private_dir = ContainedDirectory::create_new_private_child(root, "private-box")?;
    assert!(ContainedDirectory::create_new_private_child(root, "private-box").is_err());
    let reopened = ContainedDirectory::open_existing_private(&root.join("private-box"))?;
    let _ = reopened.write_atomic_file("data.bin", b"verified-payload")?;
    assert_eq!(reopened.read_private_file("data.bin")?, b"verified-payload");
    reopened.append_private_file("log.txt", b"line1\n")?;
    reopened.append_private_file("log.txt", b"line2\n")?;
    assert_eq!(reopened.read_private_file("log.txt")?, b"line1\nline2\n");
    let mut files = reopened.child_file_names()?;
    files.sort();
    assert_eq!(
        files,
        vec![String::from("data.bin"), String::from("log.txt")]
    );
    private_dir.remove_children_except(None);
    assert_eq!(reopened.child_file_names()?, Vec::<String>::new());
    Ok(())
}

fn check_deep_nested_directory_sweep(root: &Path) -> io::Result<()> {
    let deep_root = root.join("deep-sweep");
    let handle = ContainedDirectory::open_root(&deep_root)?;
    let mut cursor = deep_root.join("profile-0");
    for level in 0..40 {
        cursor = cursor.join(format!("d{level:02}"));
    }
    fs::create_dir_all(&cursor)?;
    fs::write(cursor.join("leaf.txt"), b"deep-leaf")?;
    handle.remove_children_except(None);
    assert_eq!(handle.child_directory_names()?, Vec::<String>::new());
    drop(handle);
    fs::remove_dir(&deep_root)?;
    Ok(())
}

fn run_containment_suite() -> io::Result<()> {
    let root = unique_test_dir("containment")?;
    check_portable_private_files_and_atomic_writes(&root)?;
    check_deep_nested_directory_sweep(&root)?;
    #[cfg(unix)]
    {
        let victim = prepare_victim(&root)?;
        let safe_root = check_root_and_child_symlinks_rejected(&root, &victim)?;
        check_sweep_unlinks_inner_symlinks_without_following(&safe_root, &victim)?;
        check_shared_and_owner_writable_modes_preserved(&root)?;
    }
    #[cfg(windows)]
    check_windows_private_child_strips_inherited_aces(&root)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn contained_directory_rejects_symlinks_and_unlinks_inner_links_safely() -> io::Result<()> {
    run_containment_suite()
}
