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
    assert!(dir.ensure_shared_child("evil-child").is_err());
    Ok(safe_root)
}

#[cfg(unix)]
fn check_shared_child_preserves_0755_and_strips_0022(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let parent_path = root.join("shared-parent");
    let parent = ContainedDirectory::open_root(&parent_path)?;
    let shared_path = parent_path.join("crabinary");
    fs::create_dir_all(&shared_path)?;
    fs::set_permissions(&shared_path, fs::Permissions::from_mode(0o755))?;
    let _shared = parent.ensure_shared_child("crabinary")?;
    assert_eq!(shared_path.metadata()?.permissions().mode() & 0o777, 0o755);
    let _reopened = ContainedDirectory::open_existing_owner_only_writable(&shared_path)?;
    assert!(ContainedDirectory::open_existing_private(&shared_path).is_err());

    fs::set_permissions(&shared_path, fs::Permissions::from_mode(0o775))?;
    assert!(ContainedDirectory::open_existing_owner_only_writable(&shared_path).is_err());
    let _migrated = parent.ensure_shared_child("crabinary")?;
    assert_eq!(shared_path.metadata()?.permissions().mode() & 0o777, 0o755);
    Ok(())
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

fn run_containment_suite() -> io::Result<()> {
    let root = unique_test_dir("containment")?;
    check_portable_private_files_and_atomic_writes(&root)?;
    #[cfg(unix)]
    {
        let victim = prepare_victim(&root)?;
        let safe_root = check_root_and_child_symlinks_rejected(&root, &victim)?;
        check_sweep_unlinks_inner_symlinks_without_following(&safe_root, &victim)?;
        check_shared_child_preserves_0755_and_strips_0022(&root)?;
    }
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn contained_directory_rejects_symlinks_and_unlinks_inner_links_safely() -> io::Result<()> {
    run_containment_suite()
}
