//! Integration regressions for round-2 PR #205 review findings.

#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use platform::artifact::file_identity;
use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use receipt::mac::{KEY_LEN, record_mac};
use serde::Serialize;

#[derive(Serialize)]
struct StaleIndexRecord {
    digest: Digest,
    manifest_dir: String,
    package: String,
    path: String,
    target: String,
    unit_key: UnitKey,
}

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let id = platform::process::current_process_id();
    let path = std::env::temp_dir().join(format!("crab-round2-{name}-{id}"));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn create_authority_state(root: &Path) -> io::Result<PathBuf> {
    let state = root.join("state");
    fs::create_dir_all(state.join("crabinary"))?;
    fs::set_permissions(state.join("crabinary"), fs::Permissions::from_mode(0o700))?;
    Ok(state)
}

fn create_store_with_mode(root: &Path, name: &str, mode: u32) -> io::Result<PathBuf> {
    let store = root.join(name);
    fs::create_dir_all(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(mode))?;
    Ok(store)
}

fn write_bin_project(root: &Path, name: &str, main_src: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    let toml = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    fs::write(pkg.join("Cargo.toml"), toml)?;
    fs::write(pkg.join("src/main.rs"), main_src)?;
    Ok(pkg)
}

fn base_crab_cmd(cwd: &Path, state: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.current_dir(cwd)
        .args(args)
        .env("XDG_STATE_HOME", state)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    cmd
}

fn run_crab(cwd: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    base_crab_cmd(cwd, state, args)
        .env("CRABINARY_STORE", store)
        .output()
}

fn run_crab_build_dir(
    cwd: &Path,
    state: &Path,
    store: Option<&Path>,
    build_dir: &Path,
    args: &[&str],
) -> io::Result<Output> {
    let mut cmd = base_crab_cmd(cwd, state, args);
    cmd.env("CARGO_BUILD_BUILD_DIR", build_dir);
    match store {
        Some(dir) => cmd.env("CRABINARY_STORE", dir),
        None => cmd.env_remove("CRABINARY_STORE"),
    };
    cmd.output()
}

fn assert_ok_exit(out: &Output) {
    assert!(
        out.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn mode_bits(path: &Path) -> io::Result<u32> {
    Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o777)
}

fn setup_preexisting_crabinary_dirs(pkg: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let crab_dir = pkg.join("target/crabinary");
    let receipts_dir = crab_dir.join("receipts");
    fs::create_dir_all(&receipts_dir)?;
    fs::set_permissions(&crab_dir, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&receipts_dir, fs::Permissions::from_mode(0o755))?;
    Ok((crab_dir, receipts_dir))
}

fn verify_error_receipt_migrates_directory(
    root: &Path,
    pkg: &Path,
    state: &Path,
    crab_dir: &Path,
    receipts_dir: &Path,
) -> io::Result<PathBuf> {
    let bad_store = root.join("store_is_file");
    fs::write(&bad_store, b"not-a-dir")?;
    let failed = run_crab(pkg, state, &bad_store, &["build", "--offline"])?;
    assert_eq!(failed.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("crab: StoreWriteFailed:"));
    assert_eq!(mode_bits(crab_dir)?, 0o755);
    assert_eq!(mode_bits(receipts_dir)?, 0o700);
    let err_receipt = find_single_json_receipt(receipts_dir)?;
    assert_eq!(mode_bits(&err_receipt)?, 0o600);
    Ok(err_receipt)
}

fn verify_store_and_no_store_preserve_modes(
    pkg: &Path,
    state: &Path,
    shared_store: &Path,
    crab_dir: &Path,
    err_receipt: &Path,
) -> io::Result<()> {
    assert_ok_exit(&run_crab(
        pkg,
        state,
        shared_store,
        &["check", "--offline"],
    )?);
    assert!(err_receipt.is_file());
    assert_eq!(mode_bits(shared_store)?, 0o770);
    assert_eq!(mode_bits(crab_dir)?, 0o755);
    let ns = ["build", "--offline", "--no-store"];
    assert_ok_exit(&run_crab(pkg, state, shared_store, &ns)?);
    assert_eq!(mode_bits(shared_store)?, 0o770);
    assert_eq!(mode_bits(crab_dir)?, 0o755);
    assert_eq!(mode_bits(&crab_dir.join("no-store"))?, 0o700);
    Ok(())
}

fn check_permissions_and_error_receipt_migration() -> io::Result<()> {
    let root = fixture_dir("perms-and-err-receipt")?;
    let pkg = write_bin_project(&root, "perm_app", "fn main() {}\n")?;
    let state = create_authority_state(&root)?;
    let shared_store = create_store_with_mode(&root, "shared_store", 0o770)?;
    let (crab_dir, receipts_dir) = setup_preexisting_crabinary_dirs(&pkg)?;
    let err_receipt =
        verify_error_receipt_migrates_directory(&root, &pkg, &state, &crab_dir, &receipts_dir)?;
    verify_store_and_no_store_preserve_modes(&pkg, &state, &shared_store, &crab_dir, &err_receipt)?;
    assert_eq!(mode_bits(&receipts_dir)?, 0o700);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn find_single_json_receipt(receipts_dir: &Path) -> io::Result<PathBuf> {
    for entry in fs::read_dir(receipts_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            return Ok(path);
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "missing receipt"))
}

#[test]
fn preserves_shared_store_and_crabinary_modes_and_migrates_error_receipts() -> io::Result<()> {
    check_permissions_and_error_receipt_migration()
}

fn check_relative_store_in_virtual_workspace() -> io::Result<()> {
    let root = fixture_dir("rel-store-virtual-ws")?;
    let state = create_authority_state(&root)?;
    let ws = "[workspace]\nmembers = [\"member_bin\"]\nresolver = \"3\"\n";
    fs::write(root.join("Cargo.toml"), ws)?;
    let src = "fn main() { println!(\"raw_store={}\", std::env::var(\"CRABINARY_STORE\").unwrap_or_default()); }\n";
    let _ = write_bin_project(&root, "member_bin", src)?;
    let out = base_crab_cmd(&root, &state, &["run", "--offline", "-p", "member_bin"])
        .env("CRABINARY_STORE", "./rel_cache")
        .output()?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("raw_store=./rel_cache"));
    assert!(root.join("rel_cache").is_dir());
    assert!(!root.join("member_bin/rel_cache").exists());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn relative_crabinary_store_resolves_from_coordinator_cwd_across_virtual_workspace()
-> io::Result<()> {
    check_relative_store_in_virtual_workspace()
}

fn verify_store_round_trip(pkg: &Path, state: &Path, a: &Path, b: &Path) -> io::Result<()> {
    assert_ok_exit(&run_crab(pkg, state, a, &["build", "--offline"])?);
    assert_ok_exit(&run_crab(pkg, state, b, &["build", "--offline"])?);
    assert_ok_exit(&run_crab(pkg, state, a, &["build", "--offline"])?);
    Ok(())
}

fn verify_copied_build_dir_and_stale_inode(
    pkg: &Path,
    state: &Path,
    store_a: &Path,
    bdir: &Path,
) -> io::Result<()> {
    assert_ok_exit(&run_crab_build_dir(
        pkg,
        state,
        Some(store_a),
        bdir,
        &["build", "--offline"],
    )?);
    let ns = ["build", "--offline", "--no-store"];
    assert_ok_exit(&run_crab_build_dir(pkg, state, None, bdir, &ns)?);
    plant_stale_authenticated_direct_inode_entry(pkg, store_a)?;
    let rerun = run_crab_build_dir(pkg, state, Some(store_a), bdir, &["run", "--offline"])?;
    assert_ok_exit(&rerun);
    assert!(String::from_utf8_lossy(&rerun.stdout).contains("ok"));
    Ok(())
}

fn check_store_switching_and_copied_outputs_and_stale_inode_fallback() -> io::Result<()> {
    let root = fixture_dir("store-switch-and-copied")?;
    let pkg = write_bin_project(&root, "switch_app", "fn main() { println!(\"ok\"); }\n")?;
    let state = create_authority_state(&root)?;
    let store_a = create_store_with_mode(&root, "store_a", 0o700)?;
    let store_b = create_store_with_mode(&root, "store_b", 0o700)?;
    verify_store_round_trip(&pkg, &state, &store_a, &store_b)?;
    verify_copied_build_dir_and_stale_inode(&pkg, &state, &store_a, &root.join("custom_bdir"))?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn load_store_auth_key(store: &Path) -> io::Result<([u8; KEY_LEN], String)> {
    let sub = format!("receipt-auth-{}", platform::fs::caller_scope_tag());
    let key_bytes = fs::read(store.join(sub).join("receipt-auth-key"))?;
    let key =
        <[u8; KEY_LEN]>::try_from(key_bytes.as_slice()).map_err(|_| io::Error::other("key"))?;
    let ctx_id = record_mac(&key, "crabinary.auth-context.v1", "context", &[]).to_hex();
    Ok((key, ctx_id))
}

fn build_stale_index_bytes(pkg: &Path) -> io::Result<Vec<u8>> {
    canonical::to_vec(&StaleIndexRecord {
        digest: Digest::of(b"recycled-stale-inode-payload"),
        manifest_dir: pkg.canonicalize()?.to_string_lossy().into_owned(),
        package: String::from("old_pkg@0.1.0"),
        path: String::from("debug/old_pkg"),
        target: String::from("old_pkg"),
        unit_key: UnitKey::new(Digest::of(b"old-recycled-unit")),
    })
    .map_err(io::Error::other)
}

fn write_0600_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(path, bytes)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

fn plant_stale_authenticated_direct_inode_entry(pkg: &Path, store: &Path) -> io::Result<()> {
    let id = file_identity(&fs::metadata(pkg.join("target/debug/switch_app"))?)?;
    let entry_name = format!("{}-{}", id.device(), id.node());
    let (key, ctx_id) = load_store_auth_key(store)?;
    let stale_bytes = build_stale_index_bytes(pkg)?;
    let receipts = pkg.join("target/crabinary/receipts");
    write_0600_file(&receipts.join("outputs").join(&entry_name), &stale_bytes)?;
    let mac = record_mac(&key, "crabinary.output-index.v1", &entry_name, &stale_bytes).to_hex();
    let mac_path = receipts
        .join("auth/outputs")
        .join(format!("{ctx_id}-{entry_name}.mac"));
    write_0600_file(&mac_path, mac.as_bytes())
}

#[test]
fn store_switching_no_store_copied_outputs_and_stale_inode_fallback_succeed() -> io::Result<()> {
    check_store_switching_and_copied_outputs_and_stale_inode_fallback()
}

fn plant_group_writable_neighbor_so(pkg: &Path) -> io::Result<PathBuf> {
    let neighbor_so = pkg.join("target/debug/libcrab_r2.so");
    fs::write(&neighbor_so, b"shared-neighbor-bytes")?;
    fs::set_permissions(&neighbor_so, fs::Permissions::from_mode(0o775))?;
    fs::set_permissions(
        pkg.join("target/debug/r2_origin_app"),
        fs::Permissions::from_mode(0o775),
    )?;
    Ok(neighbor_so)
}

fn verify_untrusted_then_trusted_staged_so(
    pkg: &Path,
    state: &Path,
    store: &Path,
    so: &Path,
) -> io::Result<()> {
    let rejected = run_crab(pkg, state, store, &["run", "--offline"])?;
    assert_ok_exit(&rejected);
    let rej_out = String::from_utf8_lossy(&rejected.stdout);
    assert!(rej_out.contains("staged_so=false"), "stdout={rej_out}");
    fs::set_permissions(so, fs::Permissions::from_mode(0o755))?;
    let trusted = run_crab(pkg, state, store, &["run", "--offline"])?;
    assert_ok_exit(&trusted);
    let ok_out = String::from_utf8_lossy(&trusted.stdout);
    assert!(ok_out.contains("staged_so=true"), "stdout={ok_out}");
    Ok(())
}

fn check_untrusted_neighbor_so_rejected_during_staging() -> io::Result<()> {
    let root = fixture_dir("untrusted-neighbor-so")?;
    let src = concat!(
        "fn main() {\n",
        "    let exe = std::env::current_exe().unwrap();\n",
        "    let dir = exe.parent().unwrap();\n",
        "    assert_ne!(dir, std::path::Path::new(\"target/debug\"));\n",
        "    println!(\"staged_so={}\", dir.join(\"libcrab_r2.so\").exists());\n",
        "}\n",
    );
    let pkg = write_bin_project(&root, "r2_origin_app", src)?;
    let state = create_authority_state(&root)?;
    let store = create_store_with_mode(&root, "store", 0o700)?;
    assert_ok_exit(&run_crab(&pkg, &state, &store, &["build", "--offline"])?);
    let neighbor_so = plant_group_writable_neighbor_so(&pkg)?;
    verify_untrusted_then_trusted_staged_so(&pkg, &state, &store, &neighbor_so)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn staged_execution_rejects_group_writable_neighbor_shared_libraries() -> io::Result<()> {
    check_untrusted_neighbor_so_rejected_during_staging()
}
