//! End-to-end regressions for harness-free Cargo test/bench units (`harness = false`) and broken-pipe stdout forwarding termination.
#![cfg(unix)]

use std::fs;
use std::io::{self, BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::Pin;
use receipt::receipt::Receipt;
use receipt::request::{CommandRequest, RequestDigest};
use receipt::snapshot::Saved;

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("adapter-stream-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn current_pin() -> io::Result<Pin> {
    let rustup =
        platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup unavailable"))?;
    let compiler = platform::host::pin_in(rustup).join("bin/rustc");
    let out = Command::new(compiler).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

fn read_canonical_receipt(path: &Path) -> io::Result<Receipt<Saved>> {
    let bytes = fs::read(path)?;
    let parsed: Receipt<Saved> = canonical::from_slice(&bytes).map_err(io::Error::other)?;
    let round_trip = canonical::to_vec(&parsed).map_err(io::Error::other)?;
    assert_eq!(round_trip, bytes);
    Ok(parsed)
}

fn command_receipt_path(
    pkg: &Path,
    command: &str,
    args: &[&str],
    profile: &str,
) -> io::Result<PathBuf> {
    let os_args: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
    let target_dir = pkg.join("target");
    let req = RequestDigest::of(&CommandRequest {
        command,
        args: &os_args,
        cwd: pkg,
        workspace: pkg,
        target_dir: &target_dir,
        profile,
        pin: current_pin()?,
    })?;
    Ok(target_dir
        .join("crabinary/receipts")
        .join(format!("{}.json", req.digest().to_hex())))
}

fn write_harness_free_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("harness_free_pkg");
    fs::create_dir_all(pkg.join("src"))?;
    fs::create_dir_all(pkg.join("tests"))?;
    fs::create_dir_all(pkg.join("benches"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"harness_free_pkg\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[[test]]\nname = \"raw_test\"\nharness = false\n\n[[bench]]\nname = \"raw_bench\"\nharness = false\n",
    )?;
    fs::write(
        pkg.join("src/lib.rs"),
        "#[must_use]\npub fn val() -> i32 { 7 }\n",
    )?;
    fs::write(
        pkg.join("tests/raw_test.rs"),
        "fn main() { assert_eq!(harness_free_pkg::val(), 7); }\n",
    )?;
    fs::write(
        pkg.join("benches/raw_bench.rs"),
        "fn main() { assert_eq!(harness_free_pkg::val(), 7); }\n",
    )?;
    Ok(pkg)
}

fn run_crab_with_rustflags(
    pkg: &Path,
    state: &Path,
    store: &Path,
    args: &[&str],
    rustflags: Option<&str>,
) -> io::Result<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.args(args)
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR");
    match rustflags {
        Some(flags) => cmd.env("RUSTFLAGS", flags),
        None => cmd.env_remove("RUSTFLAGS"),
    };
    cmd.output()
}

fn assert_ok_exit(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn check_harness_free_test_and_bench_targets() -> io::Result<()> {
    let root = fixture_dir("harness-free")?;
    let pkg = write_harness_free_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    assert_ok_exit(&run_crab_with_rustflags(
        &pkg,
        &state,
        &store,
        &["test", "--offline", "--no-run"],
        None,
    )?);
    assert_ok_exit(&run_crab_with_rustflags(
        &pkg,
        &state,
        &store,
        &["bench", "--offline", "--no-run"],
        None,
    )?);
    assert_ok_exit(&run_crab_with_rustflags(
        &pkg,
        &state,
        &store,
        &["build", "--offline"],
        Some("--cfg test"),
    )?);
    let test_receipt = read_canonical_receipt(&command_receipt_path(
        &pkg,
        "test",
        &["--offline", "--no-run"],
        "test",
    )?)?;
    assert!(test_receipt.units().unwrap_or(&[]).len() >= 2);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn harness_free_test_and_bench_targets_validate_unit_receipts() -> io::Result<()> {
    check_harness_free_test_and_bench_targets()
}

fn write_streaming_spammer_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("spammer_app");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"spammer_app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        "fn main() {\n    for idx in 0..200_000 {\n        println!(\"row-{idx:08}-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\");\n    }\n}\n",
    )?;
    Ok(pkg)
}

fn spawn_piped_crab_run(pkg: &Path, state: &Path, store: &Path) -> io::Result<Child> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["run", "--offline"])
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

fn wait_with_deadline(child: &mut Child, limit: Duration) -> io::Result<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "crab run hung after stdout consumer closed early",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_first_line_and_close(child: &mut Child) -> io::Result<String> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut reader = BufReader::new(stdout);
    let mut first_line = String::new();
    let _ = reader.read_line(&mut first_line)?;
    Ok(first_line)
}

fn assert_failed_run_receipt(pkg: &Path) -> io::Result<()> {
    let receipt_path = command_receipt_path(pkg, "run", &["--offline"], "dev")?;
    let cmd_receipt = read_canonical_receipt(&receipt_path)?;
    let raw = fs::read_to_string(&receipt_path)?;
    assert!(raw.contains("\"exit_status\":101"));
    assert_eq!(cmd_receipt.units().unwrap_or(&[]).len(), 0);
    Ok(())
}

fn check_early_stdout_close_terminates_without_deadlock() -> io::Result<()> {
    let root = fixture_dir("broken-pipe")?;
    let pkg = write_streaming_spammer_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    assert_ok_exit(&run_crab_with_rustflags(
        &pkg,
        &state,
        &store,
        &["build", "--offline"],
        None,
    )?);
    let mut child = spawn_piped_crab_run(&pkg, &state, &store)?;
    let first_line = read_first_line_and_close(&mut child)?;
    assert!(first_line.starts_with("row-00000000-"));
    let status = wait_with_deadline(&mut child, Duration::from_secs(5))?;
    assert_eq!(status.code(), Some(101));
    assert_failed_run_receipt(&pkg)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn early_stdout_consumer_close_terminates_without_deadlock() -> io::Result<()> {
    check_early_stdout_close_terminates_without_deadlock()
}
