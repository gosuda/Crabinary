//! Unit tests for descriptor-bound no-follow directory containment (`ContainedDirectory`).
#![cfg(target_os = "linux")]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use platform::fs::{ContainedDirectory, symlink};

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

fn prepare_victim(root: &Path) -> io::Result<PathBuf> {
    let victim = root.join("victim");
    fs::create_dir_all(victim.join("sub"))?;
    fs::write(victim.join("secret.txt"), b"intact")?;
    fs::write(victim.join("sub/deep.txt"), b"deep")?;
    Ok(victim)
}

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

fn check_sweep_unlinks_inner_symlinks_without_following(
    safe_root: &Path,
    victim: &Path,
) -> io::Result<()> {
    let dir = ContainedDirectory::open_root(safe_root)?;
    let box_dir = dir.ensure_child("box")?;
    let _lock = box_dir.open_private_file("lock")?;
    symlink(&victim.join("secret.txt"), &safe_root.join("box/bad-lock"))?;
    assert!(box_dir.open_private_file("bad-lock").is_err());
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

fn run_containment_suite() -> io::Result<()> {
    let root = unique_test_dir("containment")?;
    let victim = prepare_victim(&root)?;
    let safe_root = check_root_and_child_symlinks_rejected(&root, &victim)?;
    check_sweep_unlinks_inner_symlinks_without_following(&safe_root, &victim)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn contained_directory_rejects_symlinks_and_unlinks_inner_links_safely() -> io::Result<()> {
    run_containment_suite()
}
