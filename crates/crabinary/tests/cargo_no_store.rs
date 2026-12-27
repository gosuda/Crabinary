//! S1 Cargo coordinator `--no-store`, missing store, and receipt-write failure fallback tests (D46, D51).
#![cfg(unix)]

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::Pin;
use receipt::receipt::Receipt;
use receipt::request::{CommandRequest, RequestDigest};
use receipt::snapshot::Saved;

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-nostore-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn write_minimal_lib(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("mini");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(pkg.join("src/lib.rs"), "pub fn seven() -> i32 { 7 }\n")?;
    Ok(pkg)
}

fn current_rustup() -> io::Result<PathBuf> {
    platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup unavailable"))
}

fn current_pin() -> io::Result<Pin> {
    let rustc = platform::host::pin_in(current_rustup()?).join("bin/rustc");
    let out = Command::new(rustc).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn setup_sibling_no_store_dirs(pkg: &Path) -> io::Result<(PathBuf, PathBuf, File)> {
    let base = pkg.join("target/crabinary/no-store");
    let stale_dir = base.join("0000stale");
    fs::create_dir_all(stale_dir.join("adapter"))?;
    fs::write(stale_dir.join("adapter/old.so"), b"old")?;
    fs::write(stale_dir.join("lock"), b"")?;

    let active_dir = base.join("1111active");
    fs::create_dir_all(active_dir.join("adapter"))?;
    fs::write(active_dir.join("adapter/live.so"), b"live")?;
    let held_lock = open_locked_file(&active_dir.join("lock"))?;
    Ok((stale_dir, active_dir, held_lock))
}

fn open_locked_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

fn run_without_store_vars(
    pkg: &Path,
    state: &Path,
    cargo_home: &Path,
    rustup: &Path,
    args: &[&str],
) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(pkg)
        .env("RUSTUP_HOME", rustup)
        .env("CARGO_HOME", cargo_home)
        .env("XDG_STATE_HOME", state)
        .env_remove("CRABINARY_STORE")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("HOME")
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

fn check_no_store_sweeps_siblings_and_missing_store_is_refused() -> io::Result<()> {
    let root = fixture_dir("no-store")?;
    let pkg = write_minimal_lib(&root)?;
    let (state, cargo_home) = create_two_dirs(&root, "state", "cargo-home")?;
    let rustup = current_rustup()?;
    let (stale_dir, active_dir, held_lock) = setup_sibling_no_store_dirs(&pkg)?;

    verify_missing_and_no_store_runs(&pkg, &state, &cargo_home, &rustup)?;
    assert!(!stale_dir.join("adapter").exists());
    assert!(stale_dir.join("lock").is_file());
    assert!(active_dir.join("adapter/live.so").is_file());
    drop(held_lock);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn verify_missing_and_no_store_runs(
    pkg: &Path,
    state: &Path,
    cargo_home: &Path,
    rustup: &Path,
) -> io::Result<()> {
    let missing = run_without_store_vars(pkg, state, cargo_home, rustup, &["check", "--offline"])?;
    assert_eq!(missing.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("crab: StoreWriteFailed:"));

    let ok_out = run_without_store_vars(
        pkg,
        state,
        cargo_home,
        rustup,
        &["check", "--no-store", "--offline"],
    )?;
    assert_eq!(
        ok_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    Ok(())
}

fn create_two_dirs(root: &Path, first: &str, second: &str) -> io::Result<(PathBuf, PathBuf)> {
    let a = root.join(first);
    let b = root.join(second);
    fs::create_dir_all(&a)?;
    fs::create_dir_all(&b)?;
    Ok((a, b))
}

#[test]
fn no_store_extracts_adapter_sweeps_unlocked_siblings_and_refuses_missing_store() -> io::Result<()>
{
    check_no_store_sweeps_siblings_and_missing_store_is_refused()
}

fn check_no_store_after_cached_build_reruns_the_compiler() -> io::Result<()> {
    let root = fixture_dir("cached-validation")?;
    let pkg = write_minimal_lib(&root)?;
    let (state, store) = create_two_dirs(&root, "state", "store")?;
    let normal = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--offline"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(
        normal.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&normal.stderr)
    );
    fs::remove_dir_all(pkg.join("target/crabinary/receipts"))?;
    let validating = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--offline", "--no-store"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(
        validating.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&validating.stderr)
    );
    assert!(
        fs::read_dir(pkg.join("target/crabinary/receipts"))?
            .next()
            .is_some()
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn no_store_after_cached_build_reruns_the_compiler() -> io::Result<()> {
    check_no_store_after_cached_build_reruns_the_compiler()
}

fn plant_blocking_receipt_dir(pkg: &Path) -> io::Result<()> {
    let os_args = [std::ffi::OsString::from("--offline")];
    let target_dir = pkg.join("target");
    let req_digest = RequestDigest::of(&CommandRequest {
        command: "check",
        args: &os_args,
        cwd: pkg,
        workspace: pkg,
        target_dir: &target_dir,
        profile: "dev",
        pin: current_pin()?,
    })?;
    let blocking_dir = target_dir
        .join("crabinary/receipts")
        .join(format!("{}.json", req_digest.digest().to_hex()));
    fs::create_dir_all(blocking_dir)
}

fn check_receipt_write_failure_emits_fallback_receipt_on_stderr() -> io::Result<()> {
    let root = fixture_dir("write-fail")?;
    let pkg = write_minimal_lib(&root)?;
    let (state, store) = create_two_dirs(&root, "state", "store")?;
    plant_blocking_receipt_dir(&pkg)?;

    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check", "--offline"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(out.status.code(), Some(101));
    assert_fallback_stderr(&String::from_utf8_lossy(&out.stderr))?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn assert_fallback_stderr(stderr: &str) -> io::Result<()> {
    let lines: Vec<&str> = stderr.lines().collect();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("crab: StoreWriteFailed:"))
    );
    let json_line = lines
        .last()
        .copied()
        .ok_or_else(|| io::Error::other("missing fallback JSON line"))?;
    let parsed: Receipt<Saved> =
        canonical::from_slice(json_line.as_bytes()).map_err(io::Error::other)?;
    let encoded = canonical::to_vec(&parsed).map_err(io::Error::other)?;
    assert_eq!(encoded, json_line.as_bytes());
    assert!(json_line.contains("\"exit_status\":0"));
    assert!(json_line.contains("\"receipt_write_failed\":"));
    Ok(())
}

#[test]
fn receipt_write_failure_prints_store_write_failed_and_canonical_fallback_receipt() -> io::Result<()>
{
    check_receipt_write_failure_emits_fallback_receipt_on_stderr()
}

fn plant_symlink_traps(pkg: &Path, victim: &Path) -> io::Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(victim.join("nested"))?;
    fs::write(victim.join("keep.txt"), b"keep")?;
    fs::write(victim.join("nested/inner.txt"), b"inner")?;

    let base = pkg.join("target/crabinary/no-store");
    let stale_dir = base.join("2222stale");
    fs::create_dir_all(&stale_dir)?;
    fs::write(stale_dir.join("lock"), b"")?;
    platform::fs::symlink(victim, &stale_dir.join("inner_escape"))?;

    let evil_sibling = base.join("evil");
    platform::fs::symlink(Path::new("../../../../victim"), &evil_sibling)?;
    let hex_sibling = base.join("a".repeat(64));
    platform::fs::symlink(victim, &hex_sibling)?;
    Ok((stale_dir, evil_sibling))
}

fn check_no_store_rejects_symlink_sweep_and_symlink_base() -> io::Result<()> {
    let root = fixture_dir("symlink-sweep")?;
    let pkg = write_minimal_lib(&root)?;
    let victim = root.join("victim");
    let (state, cargo_home) = create_two_dirs(&root, "state", "cargo-home")?;
    let rustup = current_rustup()?;
    let (stale_dir, evil_sibling) = plant_symlink_traps(&pkg, &victim)?;

    let ok_out = run_without_store_vars(
        &pkg,
        &state,
        &cargo_home,
        &rustup,
        &["check", "--no-store", "--offline"],
    )?;
    assert_eq!(ok_out.status.code(), Some(0));
    assert!(victim.join("keep.txt").is_file());
    assert!(victim.join("nested/inner.txt").is_file());
    assert!(!victim.join("lock").exists());
    assert!(
        fs::symlink_metadata(&evil_sibling)?
            .file_type()
            .is_symlink()
    );
    assert!(fs::symlink_metadata(stale_dir.join("inner_escape")).is_err());

    verify_symlinked_no_store_root_refused(&root, &victim, &state, &cargo_home, &rustup)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn verify_symlinked_no_store_root_refused(
    root: &Path,
    victim: &Path,
    state: &Path,
    cargo_home: &Path,
    rustup: &Path,
) -> io::Result<()> {
    let second_root = root.join("second");
    let pkg2 = write_minimal_lib(&second_root)?;
    fs::create_dir_all(pkg2.join("target/crabinary"))?;
    platform::fs::symlink(victim, &pkg2.join("target/crabinary/no-store"))?;
    let refused = run_without_store_vars(
        &pkg2,
        state,
        cargo_home,
        rustup,
        &["check", "--no-store", "--offline"],
    )?;
    assert_eq!(refused.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("crab: StoreWriteFailed:"));
    assert!(victim.join("keep.txt").is_file());
    Ok(())
}

#[test]
fn no_store_rejects_symlink_siblings_and_symlinked_base_without_escaping() -> io::Result<()> {
    check_no_store_rejects_symlink_sweep_and_symlink_base()
}
