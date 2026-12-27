//! S1 Cargo coordinator live `<authority>/revocations` pre-runtime verification, single-retry, and no-replay tests (D20, D51).
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use platform::artifact::file_identity;
use receipt::canonical;
use receipt::capability::{Capability, Uses};
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding};
use receipt::keys::{Pin, UnitKey};
use receipt::lane::{FrontLane, GenerationLane, LaneReason};
use receipt::receipt::{Receipt, ReceiptId, ReceiptOutput, UnitMetadata, UnitProfile};
use receipt::snapshot::Saved;
use serde::Serialize;

#[derive(Serialize)]
struct RevocationRow {
    binding: Binding,
    capability: Capability,
}

#[derive(Serialize)]
struct ShimIndexEntry {
    digest: Digest,
    manifest_dir: String,
    package: String,
    path: String,
    target: String,
    unit_key: UnitKey,
}

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-revoke-{name}-{}", std::process::id()));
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
    pkg.canonicalize()
}

fn current_pin() -> io::Result<Pin> {
    let rustup =
        platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup unavailable"))?;
    let rustc = platform::host::pin_in(rustup).join("bin/rustc");
    let out = Command::new(rustc).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)?;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)
}

fn sample_grant_and_revocation_line(pin: Pin) -> io::Result<((Capability, Binding), Vec<u8>)> {
    let cap: Capability = "generate.core".parse().map_err(io::Error::other)?;
    let binding = Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        Digest::of(b"corpus"),
        Digest::of(b"population"),
        String::from("0.1.29"),
        1,
    );
    let row = RevocationRow {
        binding: binding.clone(),
        capability: cap.clone(),
    };
    let line = canonical::to_line(&row).map_err(io::Error::other)?;
    Ok(((cap, binding), line))
}

fn build_shim_receipt_bytes(
    pin: Pin,
    unit_key: UnitKey,
    pkg_dir: &Path,
    artifact_digest: Digest,
    grants: Uses,
) -> io::Result<Vec<u8>> {
    let reason = LaneReason::new("s1").ok_or_else(|| io::Error::other("empty reason"))?;
    let front = FrontLane::ReferenceFront { reason };
    let receipt = Receipt::<Saved>::new(
        ReceiptId::Unit { unit_key },
        Vec::new(),
        Some((front, GenerationLane::ProductCode)),
        grants,
        pin,
        Vec::new(),
        BTreeMap::from([(String::from("compile_us"), 1)]),
    )
    .with_unit_metadata(UnitMetadata {
        debug: None,
        linker: Some(String::from("default")),
        lto: None,
        lto_requested: None,
        manifest_dir: Some(pkg_dir.to_string_lossy().into_owned()),
        outputs: Some(vec![ReceiptOutput {
            digest: artifact_digest,
            path: String::from("debug/libmini.rmeta"),
        }]),
        package: Some(String::from("mini@0.1.0")),
        policy: Some(String::from("__POLICY_PLACEHOLDER__")),
        profile: Some(UnitProfile {
            debuginfo: String::from("2"),
            name: String::from("dev"),
            opt_level: String::from("0"),
            test: false,
        }),
        standard_library: None,
        target: Some(String::from("mini")),
    });
    canonical::to_vec(&receipt).map_err(io::Error::other)
}

fn write_shim_templates(
    root: &Path,
    pkg: &Path,
    pin: Pin,
    unit_key: UnitKey,
    artifact_digest: Digest,
) -> io::Result<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    let ((cap, binding), rev_line) = sample_grant_and_revocation_line(pin)?;
    let granted_file = root.join("granted.tpl");
    let clean_file = root.join("clean.tpl");
    let index_file = root.join("index.json");
    let rev_src = root.join("rev.line");
    fs::write(
        &granted_file,
        build_shim_receipt_bytes(
            pin,
            unit_key,
            pkg,
            artifact_digest,
            Uses::new(vec![(cap, binding)]),
        )?,
    )?;
    fs::write(
        &clean_file,
        build_shim_receipt_bytes(pin, unit_key, pkg, artifact_digest, Uses::default())?,
    )?;
    let index_bytes = canonical::to_vec(&ShimIndexEntry {
        digest: artifact_digest,
        manifest_dir: pkg.to_string_lossy().into_owned(),
        package: String::from("mini@0.1.0"),
        path: String::from("debug/libmini.rmeta"),
        target: String::from("mini"),
        unit_key,
    })
    .map_err(io::Error::other)?;
    fs::write(&index_file, index_bytes)?;
    fs::write(&rev_src, rev_line)?;
    Ok((granted_file, clean_file, index_file, rev_src))
}

fn write_shim_fixture_files(root: &Path, pkg: &Path, pin: Pin) -> io::Result<PathBuf> {
    let artifact_path = root.join("libmini.rmeta");
    fs::write(&artifact_path, b"rmeta-bytes")?;
    let id = file_identity(&fs::metadata(&artifact_path)?)?;
    let unit_key = UnitKey::new(Digest::of(b"revoke-unit"));
    let (granted, clean, index_file, rev_src) =
        write_shim_templates(root, pkg, pin, unit_key, Digest::of(b"rmeta-bytes"))?;
    let script = root.join("shim_cargo.sh");
    write_revocation_shim(
        &script,
        pkg,
        &artifact_path,
        &format!("{}-{}", id.device(), id.node()),
        &unit_key.digest().to_hex(),
        (&granted, &clean, &index_file, &rev_src),
    )?;
    Ok(script)
}

fn write_revocation_shim(
    script: &Path,
    pkg: &Path,
    artifact_path: &Path,
    index_name: &str,
    unit_hex: &str,
    files: (&Path, &Path, &Path, &Path),
) -> io::Result<()> {
    let (granted, clean, index_file, rev_src) = files;
    let manifest = pkg.join("Cargo.toml");
    let body = format!(
        "#!/bin/sh
set -eu
COUNT_FILE=\"$SHIM_COUNT_FILE\"
COUNT=0
if [ -f \"$COUNT_FILE\" ]; then COUNT=$(cat \"$COUNT_FILE\"); fi
COUNT=$((COUNT + 1))
printf '%s' \"$COUNT\" > \"$COUNT_FILE\"
mkdir -p \"$CRABINARY_RECEIPTS/outputs\"
cp '{}' \"$CRABINARY_RECEIPTS/outputs/{index_name}\"
TPL='{}'
OUT_LABEL=\"STALE_FIRST_ATTEMPT\"
if [ \"$COUNT\" -eq 1 ] && [ \"${{SHIM_WAIT_FOR_RUNTIME_REVOCATION:-0}}\" -eq 0 ]; then
  mkdir -p \"$XDG_STATE_HOME/crabinary/authority\"
  chmod 700 \"$XDG_STATE_HOME/crabinary\" \"$XDG_STATE_HOME/crabinary/authority\"
  cp '{}' \"$XDG_STATE_HOME/crabinary/authority/revocations\"
elif [ \"$COUNT\" -ne 1 ] && [ \"${{SHIM_FAIL_RETRY:-0}}\" -eq 0 ]; then
  TPL='{}'
  OUT_LABEL=\"CLEAN_RETRY_ATTEMPT\"
fi
sed \"s/__POLICY_PLACEHOLDER__/$CRABINARY_REQUEST_POLICY/g\" \"$TPL\" | tr -d '\\n' > \"$CRABINARY_RECEIPTS/{unit_hex}.json\"
printf '%s\\n' '{{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file://{}#0.1.0\",\"manifest_path\":\"{}\",\"target\":{{\"name\":\"mini\"}},\"profile\":{{\"opt_level\":\"0\",\"debuginfo\":2,\"test\":false}},\"filenames\":[\"{}\"],\"fresh\":false}}'
printf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'
printf '%s\\n' \"$OUT_LABEL\"
if [ \"${{SHIM_WAIT_FOR_RUNTIME_REVOCATION:-0}}\" -eq 1 ]; then
  while [ ! -f \"$XDG_STATE_HOME/crabinary/authority/revocations\" ]; do
    sleep 0.01
  done
fi
",
        index_file.display(),
        granted.display(),
        rev_src.display(),
        clean.display(),
        pkg.display(),
        manifest.display(),
        artifact_path.display(),
    );
    write_executable(script, &body)
}

fn check_live_revocation_triggers_single_retry_and_second_revocation_fails() -> io::Result<()> {
    let root = fixture_dir("live-revoke")?;
    let pkg = write_minimal_lib(&root)?;
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    let script = write_shim_fixture_files(&root, &pkg, current_pin()?)?;

    assert_first_retry_succeeds(&root, &pkg, &state, &store, &script)?;
    assert_second_revocation_fails(&root, &pkg, &store, &script)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn assert_first_retry_succeeds(
    root: &Path,
    pkg: &Path,
    state: &Path,
    store: &Path,
    script: &Path,
) -> io::Result<()> {
    let count_one = root.join("count1");
    let first = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["test", "--offline"])
        .current_dir(pkg)
        .env("CARGO", script)
        .env("SHIM_COUNT_FILE", &count_one)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(fs::read_to_string(&count_one)?, "2");
    assert_eq!(
        String::from_utf8_lossy(&first.stdout),
        "CLEAN_RETRY_ATTEMPT\n"
    );
    Ok(())
}

fn assert_second_revocation_fails(
    root: &Path,
    pkg: &Path,
    store: &Path,
    script: &Path,
) -> io::Result<()> {
    let state_two = root.join("state2");
    fs::create_dir_all(&state_two)?;
    let count_two = root.join("count2");
    let second = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["test", "--offline"])
        .current_dir(pkg)
        .env("CARGO", script)
        .env("SHIM_COUNT_FILE", &count_two)
        .env("SHIM_FAIL_RETRY", "1")
        .env("XDG_STATE_HOME", &state_two)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(second.status.code(), Some(101));
    assert_eq!(fs::read_to_string(&count_two)?, "2");
    assert_eq!(second.stdout, b"");
    assert!(String::from_utf8_lossy(&second.stderr).contains("crab: EffectFailed:"));
    Ok(())
}

#[test]
fn live_revocation_triggers_single_retry_and_second_revocation_fails_closed() -> io::Result<()> {
    check_live_revocation_triggers_single_retry_and_second_revocation_fails()
}

fn write_external_runtime_revocation(state: &Path, pin: Pin) -> io::Result<()> {
    let crabinary = state.join("crabinary");
    let authority = crabinary.join("authority");
    fs::create_dir_all(&authority)?;
    fs::set_permissions(&crabinary, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&authority, fs::Permissions::from_mode(0o700))?;
    let (_, rev_line) = sample_grant_and_revocation_line(pin)?;
    fs::write(authority.join("revocations"), rev_line)
}

fn prepare_runtime_revocation_fixture()
-> io::Result<(PathBuf, PathBuf, PathBuf, PathBuf, Pin, PathBuf, PathBuf)> {
    let root = fixture_dir("runtime-revoke")?;
    let pkg = write_minimal_lib(&root)?;
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    let pin = current_pin()?;
    let script = write_shim_fixture_files(&root, &pkg, pin)?;
    let count = root.join("runtime-count");
    Ok((root, pkg, state, store, pin, script, count))
}

fn check_runtime_revocation_does_not_replay_visible_run() -> io::Result<()> {
    let (root, pkg, state, store, pin, script, count) = prepare_runtime_revocation_fixture()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["run", "--offline"])
        .current_dir(&pkg)
        .env("CARGO", &script)
        .env("SHIM_COUNT_FILE", &count)
        .env("SHIM_WAIT_FOR_RUNTIME_REVOCATION", "1")
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut reader = BufReader::new(stdout);
    let mut visible = Vec::new();
    reader.read_until(b'\n', &mut visible)?;
    assert_eq!(visible, b"STALE_FIRST_ATTEMPT\n");
    write_external_runtime_revocation(&state, pin)?;
    let status = child.wait()?;
    reader.read_to_end(&mut visible)?;
    assert_eq!(status.code(), Some(0));
    assert_eq!(visible, b"STALE_FIRST_ATTEMPT\n");
    assert_eq!(fs::read_to_string(&count)?, "1");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn runtime_revocation_does_not_replay_visible_run() -> io::Result<()> {
    check_runtime_revocation_does_not_replay_visible_run()
}
