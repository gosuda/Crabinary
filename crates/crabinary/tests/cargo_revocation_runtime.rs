//! Regression tests ensuring post-execution grant revocations never replay runtime commands (D20, D51).
#![cfg(unix)]

#[path = "support/receipt_mac.rs"]
mod receipt_mac;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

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

const SIGNER_TEST: &str = "runtime_revocation_after_build_finished_does_not_replay_side_effects";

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

struct RuntimeFixture {
    root: PathBuf,
    pkg: PathBuf,
    state: PathBuf,
    store: PathBuf,
    script: PathBuf,
    rev_line: Vec<u8>,
}

struct RunResult {
    code: Option<i32>,
    rest: String,
    stderr: String,
    count: String,
    effects: String,
}

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-revoke-rt-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn write_minimal_bin(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("rt_app");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"rt_app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(pkg.join("src/main.rs"), "fn main() {}\n")?;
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
        String::from("0.1.45"),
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
    let receipt = Receipt::<Saved>::new(
        ReceiptId::Unit { unit_key },
        Vec::new(),
        Some((
            FrontLane::ReferenceFront { reason },
            GenerationLane::ProductCode,
        )),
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
            path: String::from("debug/rt_app"),
        }]),
        package: Some(String::from("rt_app@0.1.0")),
        policy: Some(String::from("__POLICY_PLACEHOLDER__")),
        profile: Some(UnitProfile {
            debuginfo: String::from("2"),
            name: String::from("dev"),
            opt_level: String::from("0"),
            test: false,
        }),
        standard_library: None,
        target: Some(String::from("rt_app")),
    });
    canonical::to_vec(&receipt).map_err(io::Error::other)
}

fn write_revocation_ledger(state: &Path, rev_line: &[u8]) -> io::Result<()> {
    let crab_dir = state.join("crabinary");
    let auth_dir = crab_dir.join("authority");
    fs::create_dir_all(&auth_dir)?;
    fs::set_permissions(&crab_dir, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&auth_dir, fs::Permissions::from_mode(0o700))?;
    let rev_path = auth_dir.join("revocations");
    fs::write(&rev_path, rev_line)?;
    fs::set_permissions(&rev_path, fs::Permissions::from_mode(0o600))
}

fn write_runtime_shim(
    script: &Path,
    pkg: &Path,
    artifact_path: &Path,
    index_name: &str,
    unit_hex: &str,
    templates: (&Path, &Path, &Path),
) -> io::Result<()> {
    let (granted, clean, index_file) = templates;
    let manifest = pkg.join("Cargo.toml");
    let signer = std::env::current_exe()?;
    let body = format!(
        "#!/bin/sh
set -eu
COUNT=0
if [ -f \"$SHIM_COUNT_FILE\" ]; then COUNT=$(cat \"$SHIM_COUNT_FILE\"); fi
COUNT=$((COUNT + 1))
printf '%s' \"$COUNT\" > \"$SHIM_COUNT_FILE\"
mkdir -p \"$CRABINARY_RECEIPTS/outputs\"
cp '{}' \"$CRABINARY_RECEIPTS/outputs/{index_name}\"
TPL='{}'
if [ \"$COUNT\" -gt 1 ]; then
  TPL='{}'
fi
sed \"s/__POLICY_PLACEHOLDER__/$CRABINARY_REQUEST_POLICY/g\" \"$TPL\" | tr -d '\\n' > \"$CRABINARY_RECEIPTS/{unit_hex}.json\"
SHIM_SIGN_KIND=output SHIM_SIGN_ID='{index_name}' SHIM_SIGN_FILE=\"$CRABINARY_RECEIPTS/outputs/{index_name}\" '{}' --exact {SIGNER_TEST} >/dev/null
SHIM_SIGN_KIND=unit SHIM_SIGN_ID='{unit_hex}.json' SHIM_SIGN_FILE=\"$CRABINARY_RECEIPTS/{unit_hex}.json\" '{}' --exact {SIGNER_TEST} >/dev/null
printf '%s\\n' '{{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file://{}#0.1.0\",\"manifest_path\":\"{}\",\"target\":{{\"name\":\"rt_app\",\"kind\":[\"bin\"]}},\"profile\":{{\"opt_level\":\"0\",\"debuginfo\":2,\"test\":false}},\"filenames\":[\"{}\"],\"fresh\":false}}'
printf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'
if [ \"$COUNT\" -eq 1 ]; then
  printf '%s\\n' 'RUNTIME_READY'
  i=0
  while [ ! -f \"$SHIM_PROCEED_FILE\" ] && [ \"$i\" -lt 500 ]; do
    sleep 0.01
    i=$((i + 1))
  done
  printf '%s\\n' 'ran' >> \"$SHIM_EFFECT_FILE\"
else
  printf '%s\\n' 'CLEAN_RETRY_ATTEMPT'
fi
",
        index_file.display(),
        granted.display(),
        clean.display(),
        signer.display(),
        signer.display(),
        pkg.display(),
        manifest.display(),
        artifact_path.display(),
    );
    write_executable(script, &body)
}

fn setup_runtime_fixture(name: &str) -> io::Result<RuntimeFixture> {
    let root = fixture_dir(name)?;
    let pkg = write_minimal_bin(&root)?;
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    let pin = current_pin()?;
    let ((cap, binding), rev_line) = sample_grant_and_revocation_line(pin)?;
    let script = write_fixture_templates(&root, &pkg, pin, cap, binding)?;
    Ok(RuntimeFixture {
        root,
        pkg,
        state,
        store,
        script,
        rev_line,
    })
}

fn write_fixture_templates(
    root: &Path,
    pkg: &Path,
    pin: Pin,
    cap: Capability,
    binding: Binding,
) -> io::Result<PathBuf> {
    let artifact = root.join("rt_app_bin");
    fs::write(&artifact, b"bin-bytes")?;
    let digest = Digest::of(b"bin-bytes");
    let id = file_identity(&fs::metadata(&artifact)?)?;
    let unit_key = UnitKey::new(Digest::of(b"runtime-revoke-unit"));
    let (granted, clean, index_file) =
        write_receipt_files(root, pkg, pin, unit_key, digest, cap, binding)?;
    let script = root.join("rt_shim.sh");
    write_runtime_shim(
        &script,
        pkg,
        &artifact,
        &format!("{}-{}", id.device(), id.node()),
        &unit_key.digest().to_hex(),
        (&granted, &clean, &index_file),
    )?;
    Ok(script)
}

fn write_receipt_files(
    root: &Path,
    pkg: &Path,
    pin: Pin,
    unit_key: UnitKey,
    digest: Digest,
    cap: Capability,
    binding: Binding,
) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let granted = root.join("granted.tpl");
    let clean = root.join("clean.tpl");
    let index_file = root.join("index.json");
    let granted_bytes =
        build_shim_receipt_bytes(pin, unit_key, pkg, digest, Uses::new(vec![(cap, binding)]))?;
    let clean_bytes = build_shim_receipt_bytes(pin, unit_key, pkg, digest, Uses::default())?;
    fs::write(&granted, granted_bytes)?;
    fs::write(&clean, clean_bytes)?;
    let index_bytes = canonical::to_vec(&ShimIndexEntry {
        digest,
        manifest_dir: pkg.to_string_lossy().into_owned(),
        package: String::from("rt_app@0.1.0"),
        path: String::from("debug/rt_app"),
        target: String::from("rt_app"),
        unit_key,
    })
    .map_err(io::Error::other)?;
    fs::write(&index_file, index_bytes)?;
    Ok((granted, clean, index_file))
}

fn spawn_with_shim(
    fix: &RuntimeFixture,
    args: &[&str],
    count_file: &Path,
    proceed_file: &Path,
    effect_file: &Path,
) -> io::Result<Child> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(&fix.pkg)
        .env("CARGO", &fix.script)
        .env("SHIM_COUNT_FILE", count_file)
        .env("SHIM_PROCEED_FILE", proceed_file)
        .env("SHIM_EFFECT_FILE", effect_file)
        .env("XDG_STATE_HOME", &fix.state)
        .env("CRABINARY_STORE", &fix.store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

fn drive_runtime_revocation(fix: &RuntimeFixture, args: &[&str]) -> io::Result<RunResult> {
    let count_file = fix.root.join("count");
    let proceed_file = fix.root.join("proceed");
    let effect_file = fix.root.join("effect");
    let mut child = spawn_with_shim(fix, args, &count_file, &proceed_file, &effect_file)?;
    let (code, rest, stderr) = handshake_and_wait(&mut child, fix, &proceed_file)?;
    Ok(RunResult {
        code,
        rest,
        stderr,
        count: fs::read_to_string(&count_file)?,
        effects: fs::read_to_string(&effect_file)?,
    })
}

fn handshake_and_wait(
    child: &mut Child,
    fix: &RuntimeFixture,
    proceed_file: &Path,
) -> io::Result<(Option<i32>, String, String)> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut reader = BufReader::new(stdout);
    let mut ready = String::new();
    let _ = reader.read_line(&mut ready)?;
    assert_eq!(ready, "RUNTIME_READY\n");
    write_revocation_ledger(&fix.state, &fix.rev_line)?;
    fs::write(proceed_file, b"go")?;
    let mut rest = String::new();
    let _ = reader.read_to_string(&mut rest)?;
    let stderr = read_child_stderr(child)?;
    let status = child.wait()?;
    Ok((status.code(), rest, stderr))
}

fn read_child_stderr(child: &mut Child) -> io::Result<String> {
    let mut stderr = String::new();
    if let Some(mut err_pipe) = child.stderr.take() {
        let _ = err_pipe.read_to_string(&mut stderr)?;
    }
    Ok(stderr)
}

fn check_runtime_revocation_does_not_replay_side_effects() -> io::Result<()> {
    if receipt_mac::maybe_run_shim_signer()? {
        return Ok(());
    }
    let fix = setup_runtime_fixture("no-replay")?;
    let res = drive_runtime_revocation(&fix, &["run", "--offline"])?;
    assert_eq!(res.code, Some(101), "{}", res.stderr);
    assert_eq!(res.count, "1");
    assert_eq!(res.effects, "ran\n");
    assert!(res.stderr.contains("crab: EffectFailed:"), "{}", res.stderr);
    let _ = fs::remove_dir_all(&fix.root);
    Ok(())
}

fn check_no_run_revocation_after_build_finished_still_retries() -> io::Result<()> {
    let fix = setup_runtime_fixture("no-run-retry")?;
    let res = drive_runtime_revocation(&fix, &["test", "--offline", "--no-run"])?;
    assert_eq!(res.code, Some(0), "{}", res.stderr);
    assert_eq!(res.count, "2");
    assert_eq!(res.effects, "ran\n");
    assert_eq!(res.rest, "CLEAN_RETRY_ATTEMPT\n");
    let _ = fs::remove_dir_all(&fix.root);
    Ok(())
}

#[test]
fn runtime_revocation_after_build_finished_does_not_replay_side_effects() -> io::Result<()> {
    check_runtime_revocation_does_not_replay_side_effects()
}

#[test]
fn no_run_revocation_after_build_finished_still_retries() -> io::Result<()> {
    check_no_run_revocation_after_build_finished_still_retries()
}
