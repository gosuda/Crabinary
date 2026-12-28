//! End-to-end regressions for shared store/receipt directory modes, error-receipt tree setup,
//! relative `CRABINARY_STORE` workspaces, cross-store receipt-key fingerprint invalidation,
//! stale recycled-inode fallback, and staged neighbor helper/resource/library authentication.

#![cfg(unix)]

#[path = "support/shared_store_cache_security.rs"]
mod shared_store_cache_security;

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "crab-auth-stage-{name}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn prepare_authority(root: &Path) -> io::Result<PathBuf> {
    let state = root.join("state");
    let authority = state.join("crabinary");
    fs::create_dir_all(&authority)?;
    fs::set_permissions(&authority, fs::Permissions::from_mode(0o700))?;
    Ok(state)
}

fn write_single_bin(root: &Path, name: &str, body: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )?;
    fs::write(pkg.join("src/main.rs"), body)?;
    Ok(pkg)
}

fn run_crab_with_store(
    cwd: &Path,
    state: &Path,
    store: Option<&str>,
    args: &[&str],
) -> io::Result<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.current_dir(cwd)
        .args(args)
        .env("XDG_STATE_HOME", state)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    match store {
        Some(val) => {
            cmd.env("CRABINARY_STORE", val);
        }
        None => {
            cmd.env_remove("CRABINARY_STORE")
                .env_remove("XDG_CACHE_HOME")
                .env_remove("HOME");
        }
    }
    cmd.output()
}

fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn verify_error_receipt_recovery(pkg: &Path, state: &Path, store: &Path) -> io::Result<()> {
    let failed = run_crab_with_store(pkg, state, None, &["check"])?;
    assert_eq!(failed.status.code(), Some(101));
    let ok = run_crab_with_store(pkg, state, store.to_str(), &["check"])?;
    assert_ok(&ok);
    Ok(())
}

fn verify_no_store_preserves_shared_receipt_modes(pkg: &Path, state: &Path) -> io::Result<()> {
    let crab_dir = pkg.join("target/crabinary");
    let receipts_dir = crab_dir.join("receipts");
    fs::set_permissions(&crab_dir, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&receipts_dir, fs::Permissions::from_mode(0o755))?;
    let no_store_out = run_crab_with_store(pkg, state, None, &["check", "--no-store"])?;
    assert_ok(&no_store_out);
    assert_eq!(fs::metadata(&crab_dir)?.permissions().mode() & 0o777, 0o755);
    assert_eq!(
        fs::metadata(&receipts_dir)?.permissions().mode() & 0o777,
        0o755
    );
    Ok(())
}

fn check_shared_store_and_receipt_modes() -> io::Result<()> {
    let root = fixture_dir("shared-modes")?;
    let state = prepare_authority(&root)?;
    let store = root.join("shared-store");
    fs::create_dir_all(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(0o775))?;
    let pkg = write_single_bin(&root, "modes_pkg", "fn main() {}\n")?;
    verify_error_receipt_recovery(&pkg, &state, &store)?;
    assert_eq!(fs::metadata(&store)?.permissions().mode() & 0o777, 0o775);
    verify_no_store_preserves_shared_receipt_modes(&pkg, &state)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn write_two_member_workspace(root: &Path) -> io::Result<PathBuf> {
    let ws = root.join("ws");
    fs::create_dir_all(ws.join("crates/m_lib/src"))?;
    fs::create_dir_all(ws.join("crates/m_bin/src"))?;
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/m_lib\", \"crates/m_bin\"]\n",
    )?;
    fs::write(
        ws.join("crates/m_lib/Cargo.toml"),
        "[package]\nname = \"m_lib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        ws.join("crates/m_lib/src/lib.rs"),
        "pub fn val() -> u32 { 42 }\n",
    )?;
    fs::write(
        ws.join("crates/m_bin/Cargo.toml"),
        "[package]\nname = \"m_bin\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nm_lib = { path = \"../m_lib\" }\n",
    )?;
    fs::write(
        ws.join("crates/m_bin/src/main.rs"),
        "fn main() { println!(\"{}\", m_lib::val()); }\n",
    )?;
    Ok(ws)
}

fn verify_store_switching(ws: &Path, state: &Path) -> io::Result<()> {
    assert_ok(&run_crab_with_store(
        ws,
        state,
        Some("./rel-store-a"),
        &["build"],
    )?);
    assert_ok(&run_crab_with_store(
        ws,
        state,
        Some("./rel-store-b"),
        &["build"],
    )?);
    assert_ok(&run_crab_with_store(
        ws,
        state,
        None,
        &["build", "--no-store"],
    )?);
    let run_a = run_crab_with_store(ws, state, Some("./rel-store-a"), &["run", "-q"])?;
    assert_ok(&run_a);
    assert_eq!(String::from_utf8_lossy(&run_a.stdout).trim(), "42");
    Ok(())
}

fn check_relative_workspace_store_and_switching() -> io::Result<()> {
    let root = fixture_dir("rel-store")?;
    let state = prepare_authority(&root)?;
    let ws = write_two_member_workspace(&root)?;
    verify_store_switching(&ws, &state)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn swap_alpha_onto_beta_inode(bin_a: &Path, bin_b: &Path) -> io::Result<()> {
    let bytes_a = fs::read(bin_a)?;
    let bytes_b = fs::read(bin_b)?;
    fs::remove_file(bin_a)?;
    fs::rename(bin_b, bin_a)?;
    fs::write(bin_a, &bytes_a)?;
    fs::write(bin_b, &bytes_b)?;
    fs::set_permissions(bin_b, fs::Permissions::from_mode(0o755))
}

fn install_copied_entry_and_recycle_inode(pkg: &Path) -> io::Result<()> {
    let bin_a = pkg.join("target/debug/alpha");
    let bin_b = pkg.join("target/debug/beta");
    let meta_a = fs::metadata(&bin_a)?;
    let meta_b = fs::metadata(&bin_b)?;
    let outputs_dir = pkg.join("target/crabinary/receipts/outputs");
    swap_alpha_onto_beta_inode(&bin_a, &bin_b)?;
    assert_eq!(fs::metadata(&bin_a)?.ino(), meta_b.ino());
    assert!(
        outputs_dir
            .join(format!("{}-{}", meta_a.dev(), meta_a.ino()))
            .is_file()
    );
    assert!(
        outputs_dir
            .join(format!("{}-{}", meta_b.dev(), meta_b.ino()))
            .is_file()
    );
    Ok(())
}

fn write_two_bins_package(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("two_bins");
    fs::create_dir_all(pkg.join("src/bin"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"two_bins\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        pkg.join("src/bin/alpha.rs"),
        "fn main() { println!(\"A\"); }\n",
    )?;
    fs::write(
        pkg.join("src/bin/beta.rs"),
        "fn main() { println!(\"B\"); }\n",
    )?;
    Ok(pkg)
}

fn check_recycled_inode_falls_back_to_copied_output() -> io::Result<()> {
    let root = fixture_dir("recycled-inode")?;
    let state = prepare_authority(&root)?;
    let store = root.join("store");
    let pkg = write_two_bins_package(&root)?;
    assert_ok(&run_crab_with_store(
        &pkg,
        &state,
        store.to_str(),
        &["build"],
    )?);
    install_copied_entry_and_recycle_inode(&pkg)?;
    let out = run_crab_with_store(&pkg, &state, store.to_str(), &["run", "--bin", "alpha"])?;
    assert_ok(&out);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "A");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn stage_test_main_source() -> &'static str {
    r#"fn main() {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap();
    let leaf = std::fs::read_to_string(dir.join("assets/nested/deeper/leaf.txt")).unwrap();
    let out = std::process::Command::new(dir.join("helper-tool")).output().unwrap();
    assert!(out.status.success());
    assert!(!dir.join("libuntrusted.so").exists());
    assert!(!dir.join("deps/libuntrusted.so").exists());
    let ld = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
    assert!(!ld.contains("staged_app/target/debug"), "ld={ld}");
    assert!(ld.contains("profile-0"), "ld={ld}");
    println!("{leaf}:{}", String::from_utf8_lossy(&out.stdout).trim());
}
"#
}

fn write_untrusted_shared_objects(debug_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(debug_dir.join("deps"))?;
    for bad in [
        debug_dir.join("libuntrusted.so"),
        debug_dir.join("deps/libuntrusted.so"),
    ] {
        fs::write(&bad, b"unauthenticated-shared-object")?;
        fs::set_permissions(&bad, fs::Permissions::from_mode(0o775))?;
    }
    Ok(())
}

fn populate_group_writable_target_neighbors(pkg: &Path) -> io::Result<()> {
    let debug_dir = pkg.join("target/debug");
    fs::create_dir_all(debug_dir.join("assets/nested/deeper"))?;
    fs::write(debug_dir.join("assets/nested/deeper/leaf.txt"), b"deep-ok")?;
    let helper = debug_dir.join("helper-tool");
    fs::write(&helper, b"#!/bin/sh\nprintf 'helper-ok'\n")?;
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755))?;
    write_untrusted_shared_objects(&debug_dir)?;
    fs::set_permissions(&debug_dir, fs::Permissions::from_mode(0o775))
}

fn check_staged_helper_and_untrusted_so_rejected() -> io::Result<()> {
    let root = fixture_dir("staged-neighbors")?;
    let state = prepare_authority(&root)?;
    let store = root.join("store");
    let pkg = write_single_bin(&root, "staged_app", stage_test_main_source())?;
    assert_ok(&run_crab_with_store(
        &pkg,
        &state,
        store.to_str(),
        &["build"],
    )?);
    populate_group_writable_target_neighbors(&pkg)?;
    let run_out = run_crab_with_store(&pkg, &state, store.to_str(), &["run", "-q"])?;
    assert_ok(&run_out);
    assert_eq!(
        String::from_utf8_lossy(&run_out.stdout).trim(),
        "deep-ok:helper-ok"
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn shared_store_and_receipt_modes_survive_no_store_and_error_receipts() -> io::Result<()> {
    check_shared_store_and_receipt_modes()
}

#[test]
fn relative_workspace_store_and_cross_store_switching_succeed() -> io::Result<()> {
    check_relative_workspace_store_and_switching()
}

#[test]
fn recycled_inode_index_falls_back_to_copied_output() -> io::Result<()> {
    check_recycled_inode_falls_back_to_copied_output()
}

#[test]
fn staged_helper_executes_and_untrusted_origin_so_rejected() -> io::Result<()> {
    check_staged_helper_and_untrusted_so_rejected()
}

#[test]
fn shared_store_isolates_and_authenticates_instance_cache() -> io::Result<()> {
    shared_store_cache_security::check_shared_store_isolates_and_authenticates_instance_cache()
}
