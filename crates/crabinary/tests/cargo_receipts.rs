//! S1 Cargo coordinator unit/command receipt, hard-link index, copy fallback, and `ReceiptMissing` tests (D21, D51).
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use platform::artifact::file_identity;
use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::{Pin, UnitKey};
use receipt::receipt::{Receipt, ReceiptId};
use receipt::request::{CommandRequest, RequestDigest};
use receipt::snapshot::Saved;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct TestIndexEntry {
    digest: Digest,
    manifest_dir: String,
    package: String,
    path: String,
    target: String,
    unit_key: UnitKey,
}

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-receipts-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn write_sample_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("sample");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(
        pkg.join("src/lib.rs"),
        "#[must_use]\npub fn answer() -> i32 { 42 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() { assert_eq!(super::answer(), 42); }\n}\n",
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        "fn main() { println!(\"answer={}\", sample::answer()); }\n",
    )?;
    Ok(pkg)
}

fn run_crab(pkg: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

fn current_pin() -> io::Result<Pin> {
    let rustup =
        platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup unavailable"))?;
    let rustc = platform::host::pin_in(rustup).join("bin/rustc");
    let out = Command::new(rustc).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn command_receipt_path(
    pkg: &Path,
    command: &str,
    args: &[&str],
    profile: &str,
) -> io::Result<PathBuf> {
    let pin = current_pin()?;
    let os_args: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
    let target_dir = pkg.join("target");
    let req = RequestDigest::of(&CommandRequest {
        command,
        args: &os_args,
        cwd: pkg,
        workspace: pkg,
        target_dir: &target_dir,
        profile,
        pin,
    })?;
    Ok(target_dir
        .join("crabinary/receipts")
        .join(format!("{}.json", req.digest().to_hex())))
}

fn read_canonical_receipt(path: &Path) -> io::Result<Receipt<Saved>> {
    let bytes = fs::read(path)?;
    let parsed: Receipt<Saved> = canonical::from_slice(&bytes).map_err(io::Error::other)?;
    let round_trip = canonical::to_vec(&parsed).map_err(io::Error::other)?;
    assert_eq!(round_trip, bytes);
    Ok(parsed)
}

fn assert_ok_exit(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn check_build_and_test_persist_receipts_and_reuse_fresh_units() -> io::Result<()> {
    let root = fixture_dir("build-test")?;
    let pkg = write_sample_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;

    let check_out = run_crab(&pkg, &state, &store, &["check", "--offline"])?;
    assert_ok_exit(&check_out);
    assert_eq!(check_out.stdout, b"");

    assert_ok_exit(&run_crab(&pkg, &state, &store, &["build", "--offline"])?);
    assert_ok_exit(&run_crab(&pkg, &state, &store, &["build", "--offline"])?);
    verify_build_receipts(&pkg)?;
    verify_test_stdout(&pkg, &state, &store)?;

    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

fn verify_build_receipts(pkg: &Path) -> io::Result<()> {
    let policy_hex = fs::read_to_string(pkg.join("target/crabinary/policy"))?;
    assert_eq!(policy_hex.len(), 64);
    let cmd_path = command_receipt_path(pkg, "build", &["--offline"], "dev")?;
    let cmd_receipt = read_canonical_receipt(&cmd_path)?;
    assert_eq!(cmd_receipt.policy(), Some(policy_hex.as_str()));
    let units = cmd_receipt.units().unwrap_or(&[]);
    assert!(units.len() >= 2);
    assert_ne!(cmd_receipt.inputs().len(), 0);
    verify_unit_receipts_and_hard_link(pkg, units, &policy_hex)
}

fn verify_test_stdout(pkg: &Path, state: &Path, store: &Path) -> io::Result<()> {
    let test_out = run_crab(pkg, state, store, &["test", "--offline"])?;
    assert_ok_exit(&test_out);
    let test_stdout = String::from_utf8_lossy(&test_out.stdout);
    assert!(test_stdout.contains("test result: ok"), "{test_stdout}");
    assert!(!test_stdout.contains("\"reason\":\"compiler-artifact\""));
    Ok(())
}

fn verify_unit_receipts_and_hard_link(
    pkg: &Path,
    units: &[UnitKey],
    policy_hex: &str,
) -> io::Result<()> {
    let receipts_dir = pkg.join("target/crabinary/receipts");
    let mut executable_units = 0;
    for key in units {
        let unit_path = receipts_dir.join(format!("{}.json", key.digest().to_hex()));
        let unit = read_canonical_receipt(&unit_path)?;
        assert_eq!(unit.id(), ReceiptId::Unit { unit_key: *key });
        assert_eq!(unit.policy(), Some(policy_hex));
        assert_eq!(unit.package(), Some("sample@0.1.0"));
        assert_eq!(unit.target(), Some("sample"));
        assert_ne!(unit.outputs().unwrap_or(&[]), []);
        if unit
            .outputs()
            .unwrap_or(&[])
            .iter()
            .any(|out| out.path.ends_with("/out/sample"))
        {
            executable_units += 1;
            verify_linked_standard_library(&unit);
        }
    }
    assert_eq!(executable_units, 1);
    let meta = fs::metadata(pkg.join("target/debug/sample"))?;
    let id = file_identity(&meta)?;
    let index_path = receipts_dir
        .join("outputs")
        .join(format!("{}-{}", id.device(), id.node()));
    assert!(index_path.is_file());
    Ok(())
}

fn verify_linked_standard_library(unit: &Receipt<Saved>) {
    let libraries = unit.standard_library().unwrap_or(&[]);
    assert!(
        libraries.iter().any(|name| name.starts_with("libstd-")),
        "missing libstd in {libraries:?}"
    );
    for inventory_only in ["libtest-", "libproc_macro-", "libprofiler_builtins-"] {
        assert!(
            !libraries
                .iter()
                .any(|name| name.starts_with(inventory_only)),
            "unlinked sysroot inventory archive {inventory_only} recorded in {libraries:?}"
        );
    }
}
#[test]
fn crab_build_and_test_persist_unit_and_command_receipts_and_reuse_fresh_units() -> io::Result<()> {
    check_build_and_test_persist_receipts_and_reuse_fresh_units()
}

fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)?;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)
}

fn prepare_copied_rlib(root: &Path, pkg: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let cmd_path = command_receipt_path(pkg, "build", &["--offline", "--lib"], "dev")?;
    let cmd_receipt = read_canonical_receipt(&cmd_path)?;
    let lib_key = cmd_receipt
        .units()
        .and_then(|items| items.first())
        .copied()
        .ok_or_else(|| io::Error::other("missing lib unit"))?;
    let unit_path = pkg
        .join("target/crabinary/receipts")
        .join(format!("{}.json", lib_key.digest().to_hex()));
    let unit_receipt = read_canonical_receipt(&unit_path)?;
    let rlib_rel = &unit_receipt
        .outputs()
        .unwrap_or(&[])
        .iter()
        .find(|out| {
            Path::new(&out.path)
                .extension()
                .is_some_and(|ext| ext == "rlib")
        })
        .ok_or_else(|| io::Error::other("missing rlib output"))?
        .path;
    let copied_rlib = root.join("copied_libsample.rlib");
    fs::copy(pkg.join("target").join(rlib_rel), &copied_rlib)?;
    Ok((copied_rlib, unit_path))
}

fn check_copied_artifacts_and_damaged_or_ambiguous_receipts() -> io::Result<()> {
    let root = fixture_dir("copy-fallback")?;
    let pkg = write_sample_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;

    assert_ok_exit(&run_crab(
        &pkg,
        &state,
        &store,
        &["build", "--offline", "--lib"],
    )?);
    let (copied_rlib, unit_path) = prepare_copied_rlib(&root, &pkg)?;
    let fake_cargo = root.join("fake_cargo_copy.sh");
    assert_copy_fragments_succeed(&pkg, &state, &store, &fake_cargo, &copied_rlib)?;
    assert_ambiguous_and_missing_fail(&pkg, &state, &store, &fake_cargo, &copied_rlib, &unit_path)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn assert_copy_fragments_succeed(
    pkg: &Path,
    state: &Path,
    store: &Path,
    fake_cargo: &Path,
    copied_rlib: &Path,
) -> io::Result<()> {
    let pkg_canon = pkg.canonicalize()?;
    let manifest_canon = pkg.join("Cargo.toml").canonicalize()?;
    for pkg_id in [
        format!("path+file://{}#0.1.0", pkg_canon.display()),
        format!("path+file://{}#sample@0.1.0", pkg_canon.display()),
    ] {
        write_fake_artifact_cargo(fake_cargo, &pkg_id, &manifest_canon, copied_rlib)?;
        assert_ok_exit(&run_crab_with_cargo(pkg, state, store, fake_cargo)?);
    }
    Ok(())
}

fn write_fake_artifact_cargo(
    script: &Path,
    pkg_id: &str,
    manifest: &Path,
    copied_rlib: &Path,
) -> io::Result<()> {
    let line = format!(
        "{{\"reason\":\"compiler-artifact\",\"package_id\":\"{pkg_id}\",\"manifest_path\":\"{}\",\"target\":{{\"name\":\"sample\",\"kind\":[\"lib\"]}},\"profile\":{{\"opt_level\":\"0\",\"debuginfo\":2,\"test\":false}},\"filenames\":[\"{}\"],\"fresh\":true}}",
        manifest.display(),
        copied_rlib.display()
    );
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' '{line}'\nprintf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'\n"
    );
    write_executable(script, &body)
}

fn run_crab_with_cargo(pkg: &Path, state: &Path, store: &Path, cargo: &Path) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--offline", "--lib"])
        .current_dir(pkg)
        .env("CARGO", cargo)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

fn assert_ambiguous_and_missing_fail(
    pkg: &Path,
    state: &Path,
    store: &Path,
    fake_cargo: &Path,
    copied_rlib: &Path,
    unit_path: &Path,
) -> io::Result<()> {
    let dup_path = plant_duplicate_index(pkg, copied_rlib)?;
    let ambig = run_crab_with_cargo(pkg, state, store, fake_cargo)?;
    assert_eq!(ambig.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&ambig.stderr).contains("crab: ReceiptMissing:"));

    fs::remove_file(&dup_path)?;
    fs::remove_file(unit_path)?;
    let missing = run_crab_with_cargo(pkg, state, store, fake_cargo)?;
    assert_eq!(missing.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("crab: ReceiptMissing:"));
    Ok(())
}

fn plant_duplicate_index(pkg: &Path, copied_rlib: &Path) -> io::Result<PathBuf> {
    let duplicate = TestIndexEntry {
        digest: Digest::of(&fs::read(copied_rlib)?),
        manifest_dir: pkg.canonicalize()?.to_string_lossy().into_owned(),
        package: String::from("sample@0.1.0"),
        path: String::from("debug/libsample.rlib"),
        target: String::from("sample"),
        unit_key: UnitKey::new(Digest::of(b"second-unit")),
    };
    let dup_path = pkg.join("target/crabinary/receipts/outputs/999999-999999");
    let bytes = canonical::to_vec(&duplicate).map_err(io::Error::other)?;
    fs::write(&dup_path, bytes)?;
    Ok(dup_path)
}

#[test]
fn copied_artifacts_and_damaged_or_ambiguous_receipts_enforce_d51() -> io::Result<()> {
    check_copied_artifacts_and_damaged_or_ambiguous_receipts()
}

fn check_release_and_clustered_qr_reuse_fresh_receipts() -> io::Result<()> {
    let root = fixture_dir("release-qr")?;
    let pkg = write_sample_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    assert_ok_exit(&run_crab(
        &pkg,
        &state,
        &store,
        &["build", "--offline", "--release"],
    )?);
    let second = run_crab(
        &pkg,
        &state,
        &store,
        &["build", "--offline", "-qr", "--message-format=json"],
    )?;
    assert_ok_exit(&second);
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(stdout.contains("\"fresh\":true"), "{stdout}");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn release_and_clustered_qr_reuse_fresh_receipts() -> io::Result<()> {
    check_release_and_clustered_qr_reuse_fresh_receipts()
}
