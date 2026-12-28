//! Shared-store (`0770`) per-user cache, adapter, and restart isolation regressions.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use super::{assert_ok, fixture_dir, prepare_authority, run_crab_with_store, write_single_bin};

const VICTIM_BIN_SRC: &str =
    "#[inline(never)]\nfn val() -> u32 { 42 }\nfn main() { println!(\"{}\", val()); }\n";

fn frame_unkeyed_s1rec(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(14 + payload.len() + 64);
    framed.extend_from_slice(b"S1REC");
    framed.push(tag);
    framed.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    framed.extend_from_slice(payload);
    framed.extend_from_slice(receipt::digest::Digest::of(&framed).to_hex().as_bytes());
    framed
}

fn plant_peer_root_directories(shared_store: &Path) -> io::Result<()> {
    for dir in ["instance", "restart", "adapter"] {
        fs::create_dir_all(shared_store.join(dir))?;
    }
    let fake_key = receipt::digest::Digest::of(b"peer-planted-instance").to_hex();
    let forged = frame_unkeyed_s1rec(b'I', b"attacker-elf-object-bytes");
    fs::write(shared_store.join("instance").join(fake_key), &forged)?;
    let damaged_so = format!(
        "{}{}",
        "0".repeat(64),
        platform::artifact::DYNAMIC_LIBRARY_EXTENSION
    );
    fs::write(
        shared_store.join("adapter").join(damaged_so),
        b"peer-library",
    )
}

fn prepare_shared_0770_store(root: &Path) -> io::Result<PathBuf> {
    let store = root.join("shared-0770");
    fs::create_dir_all(&store)?;
    plant_peer_root_directories(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(0o770))?;
    Ok(store)
}

fn verify_private_user_partitions(shared_store: &Path) -> io::Result<()> {
    assert_eq!(
        fs::metadata(shared_store)?.permissions().mode() & 0o777,
        0o770
    );
    let tag = platform::fs::effective_user_tag();
    let auth_dir = shared_store.join(format!("receipt-auth-{tag}"));
    let cache_dir = shared_store.join(format!("cache-{tag}"));
    assert_eq!(fs::metadata(&auth_dir)?.permissions().mode() & 0o777, 0o700);
    assert_eq!(
        fs::metadata(&cache_dir)?.permissions().mode() & 0o777,
        0o700
    );
    assert!(cache_dir.join("adapter").is_dir());
    assert!(cache_dir.join("restart").is_dir());
    assert_eq!(fs::read_dir(shared_store.join("adapter"))?.count(), 1);
    assert_eq!(fs::read_dir(shared_store.join("restart"))?.count(), 0);
    Ok(())
}

fn write_abort_victim_pkg(root: &Path) -> io::Result<PathBuf> {
    let victim = write_single_bin(&root.join("victim"), "shared_app", VICTIM_BIN_SRC)?;
    let mut manifest = fs::read_to_string(victim.join("Cargo.toml"))?;
    manifest.push_str("\n[profile.dev]\npanic = \"abort\"\n");
    fs::write(victim.join("Cargo.toml"), manifest)?;
    Ok(victim)
}

pub(super) fn check_shared_store_isolates_and_authenticates_instance_cache() -> io::Result<()> {
    let root = fixture_dir("shared-cache-auth")?;
    let state = prepare_authority(&root)?;
    let store = prepare_shared_0770_store(&root)?;
    let victim = write_abort_victim_pkg(&root)?;
    assert_ok(&run_crab_with_store(
        &victim,
        &state,
        store.to_str(),
        &["build"],
    )?);
    verify_private_user_partitions(&store)?;
    let out = run_crab_with_store(&victim, &state, store.to_str(), &["run", "-q"])?;
    assert_ok(&out);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "42");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}
