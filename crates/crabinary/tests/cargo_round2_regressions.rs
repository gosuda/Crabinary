//! End-to-end regressions for contained command/error receipt and policy persistence,
//! fail-closed malformed foreign `.mac` tag rejection, and relative `CRABINARY_RECEIPTS`
//! normalization in the compiler role.

#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "crab-round2-{name}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn prepare_authority_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let authority = state.join("crabinary");
    fs::create_dir_all(&authority)?;
    fs::set_permissions(&authority, fs::Permissions::from_mode(0o700))?;
    let store = root.join("store");
    fs::create_dir_all(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700))?;
    Ok((state, store))
}

fn write_single_bin(root: &Path, name: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[profile.dev]\npanic = \"abort\"\n"
        ),
    )?;
    fs::write(pkg.join("src/main.rs"), "fn main() { println!(\"ok\"); }\n")?;
    Ok(pkg)
}

fn run_crab(cwd: &Path, state: &Path, store: Option<&Path>, args: &[&str]) -> io::Result<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .env("XDG_STATE_HOME", state)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    match store {
        Some(dir) => {
            cmd.env("CRABINARY_STORE", dir);
        }
        None => {
            cmd.env_remove("CRABINARY_STORE")
                .env_remove("XDG_CACHE_HOME")
                .env_remove("HOME");
        }
    }
    cmd.output()
}

fn assert_symlink_redirect_rejected_with_stderr_fallback(
    pkg: &Path,
    state: &Path,
    store: Option<&Path>,
    victim_dir: &Path,
) -> io::Result<()> {
    let out = run_crab(pkg, state, store, &["build", "--offline"])?;
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("StoreWriteFailed"),
        "expected StoreWriteFailed diagnostic, got: {stderr}"
    );
    assert!(
        stderr.contains("\"receipt_write_failed\""),
        "expected D51 fallback receipt on stderr, got: {stderr}"
    );
    assert_eq!(fs::read_dir(victim_dir)?.count(), 0);
    Ok(())
}

fn verify_error_receipt_symlink_rejected(
    root: &Path,
    state: &Path,
    victim: &Path,
) -> io::Result<()> {
    let pkg_err = write_single_bin(root, "err_pkg")?;
    fs::create_dir_all(pkg_err.join("target/crabinary"))?;
    platform::fs::symlink(victim, &pkg_err.join("target/crabinary/receipts"))?;
    assert_symlink_redirect_rejected_with_stderr_fallback(&pkg_err, state, None, victim)
}

fn verify_policy_symlink_rejected(
    root: &Path,
    state: &Path,
    store: &Path,
    victim: &Path,
) -> io::Result<()> {
    let pkg_pol = write_single_bin(root, "pol_pkg")?;
    fs::create_dir_all(pkg_pol.join("target"))?;
    platform::fs::symlink(victim, &pkg_pol.join("target/crabinary"))?;
    assert_symlink_redirect_rejected_with_stderr_fallback(&pkg_pol, state, Some(store), victim)
}

fn check_contained_command_error_and_policy_writes_reject_symlinks() -> io::Result<()> {
    let root = fixture_dir("contained-cmd-receipt")?;
    let (state, store) = prepare_authority_and_store(&root)?;
    let victim = root.join("victim-outside");
    fs::create_dir_all(&victim)?;
    verify_error_receipt_symlink_rejected(&root, &state, &victim)?;
    verify_policy_symlink_rejected(&root, &state, &store, &victim)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn corrupt_output_macs_with_foreign_prefix(pkg: &Path) -> io::Result<()> {
    let auth_outputs = pkg.join("target/crabinary/receipts/auth/outputs");
    let fake_foreign_id = "f".repeat(64);
    let malformed = format!("{fake_foreign_id}:corrupted-non-hex-mac");
    let mut count = 0_usize;
    for entry in fs::read_dir(&auth_outputs)? {
        let path = entry?.path();
        if path.is_file() {
            fs::write(&path, &malformed)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            count += 1;
        }
    }
    assert!(count > 0);
    Ok(())
}

fn check_malformed_foreign_mac_tag_fails_closed() -> io::Result<()> {
    let root = fixture_dir("malformed-foreign-mac")?;
    let (state, store) = prepare_authority_and_store(&root)?;
    let pkg = write_single_bin(&root, "mac_app")?;
    let first = run_crab(&pkg, &state, Some(&store), &["build", "--offline"])?;
    assert!(
        first.status.success(),
        "initial build failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    corrupt_output_macs_with_foreign_prefix(&pkg)?;
    let second = run_crab(&pkg, &state, Some(&store), &["run", "--offline"])?;
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("ReceiptMissing"),
        "expected fail-closed ReceiptMissing, got: {stderr}"
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn check_relative_crabinary_receipts_persists_in_compiler_role() -> io::Result<()> {
    let root = fixture_dir("rel-role-receipts")?;
    let (state, store) = prepare_authority_and_store(&root)?;
    let src = root.join("lib.rs");
    fs::write(&src, "pub fn answer() -> u32 { 7 }\n")?;
    let out_dir = root.join("out");
    fs::create_dir_all(&out_dir)?;
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(&root)
        .args([
            "--crate-name",
            "relsample",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
            "-C",
            "panic=abort",
            "-C",
            "embed-bitcode=no",
            "--out-dir",
            "out",
            "lib.rs",
        ])
        .stdin(Stdio::null())
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_RECEIPTS", "crabinary/receipts")
        .env("CRABINARY_STORE", &store)
        .env("XDG_STATE_HOME", &state)
        .output()?;
    assert!(
        out.status.success(),
        "compiler role failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(root.join("crabinary/receipts/outputs").is_dir());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn contained_command_error_and_policy_writes_reject_symlinks() -> io::Result<()> {
    check_contained_command_error_and_policy_writes_reject_symlinks()
}

#[test]
fn malformed_foreign_mac_tag_fails_closed() -> io::Result<()> {
    check_malformed_foreign_mac_tag_fails_closed()
}

#[test]
fn relative_crabinary_receipts_persists_in_compiler_role() -> io::Result<()> {
    check_relative_crabinary_receipts_persists_in_compiler_role()
}
