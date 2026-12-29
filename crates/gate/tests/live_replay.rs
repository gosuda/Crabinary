//! Live end-to-end tests of shipped `gate run` authority promotion and
//! `Kind::Crate` forced `ProductCode` replay.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, ExpectedBindings, Grant};

#[path = "live_replay/support.rs"]
mod support;

use support::{
    ADAPTER_HEX, CORE_CAP, EPOCHS_REL, GRANTS_REL, MANIFEST_REL, STAGE_VERSION, TempTree,
    TestResult, build_live_corpus, current_pin, refresh_crab_with, run_gate, run_gate_binary,
    verified_crab_sibling,
};

fn verify_granted_epoch(
    tree: &TempTree,
    manifest_digest: Digest,
    pop_digest: Digest,
    epoch: u64,
) -> TestResult {
    assert_eq!(
        tree.read_string(EPOCHS_REL)?,
        format!(r#"{{"generate.core":{epoch}}}"#)
    );
    let pin = current_pin()?;
    let core: Capability = CORE_CAP.parse()?;
    let binding = Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        manifest_digest,
        pop_digest,
        STAGE_VERSION.to_owned(),
        epoch,
    );
    let expected = ExpectedBindings::new([(core.clone(), binding.clone())]);
    let table_bytes = fs::read(tree.path().join(GRANTS_REL))?;
    let grants = Grant::parse(&table_bytes, &pin, &expected)?;
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].capability(), &core);
    assert_eq!(grants[0].binding(), &binding);
    let expected_pkg = format!(
        "embedded adapter {ADAPTER_HEX} grants {}\n",
        Digest::of(&table_bytes).to_hex()
    );
    assert_eq!(tree.read_string("target/gate/packaging.txt")?, expected_pkg);
    Ok(())
}

#[test]
fn live_gate_run_promotes_verifies_withdraws_and_regrants_multi_unit_crate() -> TestResult {
    check_live_promote_verify_withdraw_regrant()
}

fn check_live_promote_verify_withdraw_regrant() -> TestResult {
    let tree = TempTree::new("promote")?;
    let (manifest_digest, pop_digest) =
        build_live_corpus(&tree, r#""generate.core","generate.unwind""#)?;
    let results = tree.path().join("results");
    let results_str = results.to_string_lossy().into_owned();
    let first = run_gate(
        &tree,
        &["run", "--results", &results_str, MANIFEST_REL, CORE_CAP],
    )?;
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    verify_granted_epoch(&tree, manifest_digest, pop_digest, 1)?;
    assert_eq!(fs::read_dir(&results)?.count(), 21);
    check_verify_and_regrant(&tree, &results_str, manifest_digest, pop_digest)
}

fn check_verify_and_regrant(
    tree: &TempTree,
    results_str: &str,
    manifest_digest: Digest,
    pop_digest: Digest,
) -> TestResult {
    let verify = run_gate(
        tree,
        &[
            "run",
            "--verify-authority",
            "--results",
            results_str,
            MANIFEST_REL,
            CORE_CAP,
        ],
    )?;
    assert_eq!(verify.status.code(), Some(0), "{verify:?}");
    let withdraw = run_gate(tree, &["reconcile", "--withdraw-only", CORE_CAP])?;
    assert_eq!(withdraw.status.code(), Some(0), "{withdraw:?}");
    assert_eq!(tree.read_string(GRANTS_REL)?, r#"{"rows":[]}"#);
    let regrant = run_gate(
        tree,
        &["run", "--results", results_str, MANIFEST_REL, CORE_CAP],
    )?;
    assert_eq!(regrant.status.code(), Some(0), "{regrant:?}");
    verify_granted_epoch(tree, manifest_digest, pop_digest, 2)
}

#[test]
fn live_gate_run_crate_capability_miss_records_fallback_and_writes_no_authority() -> TestResult {
    check_live_crate_capability_miss()
}

fn check_live_crate_capability_miss() -> TestResult {
    let tree = TempTree::new("fallback")?;
    build_live_corpus(&tree, r#""generate.core""#)?;
    let failed = run_gate(&tree, &["run", MANIFEST_REL, CORE_CAP])?;
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("kind-fallback"), "{stderr}");
    assert_eq!(tree.read_string(EPOCHS_REL)?, "{}");
    assert_eq!(tree.read_string(GRANTS_REL)?, r#"{"rows":[]}"#);
    Ok(())
}

#[test]
fn live_gate_run_rejects_faulty_replayed_binary_runtime_behavior() -> TestResult {
    check_live_faulty_replayed_binary_rejected()
}

fn stage_fault_injecting_tools(tree: &TempTree, real_crab: &Path) -> TestResult<PathBuf> {
    let tools = tree.path().join("tools");
    fs::create_dir_all(&tools)?;
    let staged_gate = tools.join("gate");
    fs::copy(env!("CARGO_BIN_EXE_gate"), &staged_gate)?;
    let staged_crab = tools.join("crab");
    let quoted_crab = real_crab.display().to_string().replace('\'', "'\\''");
    let wrapper = format!(
        "#!/bin/sh\nif [ \"${{CRABINARY_FORCE_LANE:-}}\" = \"ProductCode\" ] && [ \"${{CARGO_BIN_NAME:-}}\" = \"demo\" ]; then\n    exec '{quoted_crab}' \"$@\" --cfg faulty_candidate_bin\nfi\nexec '{quoted_crab}' \"$@\"\n"
    );
    fs::write(&staged_crab, wrapper)?;
    let mut mode = fs::metadata(&staged_crab)?.permissions();
    mode.set_mode(0o755);
    fs::set_permissions(&staged_crab, mode.clone())?;
    fs::set_permissions(&staged_gate, mode)?;
    Ok(staged_gate)
}

fn check_live_faulty_replayed_binary_rejected() -> TestResult {
    let real_crab = verified_crab_sibling();
    let tree = TempTree::new("faulty-bin")?;
    build_live_corpus(&tree, r#""generate.core","generate.unwind""#)?;
    let staged_gate = stage_fault_injecting_tools(&tree, &real_crab)?;
    let failed = run_gate_binary(&staged_gate, &tree, &["run", MANIFEST_REL, CORE_CAP])?;
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("difference crates/demo-0.1.0.crate exit-status reference 0 candidate 4"),
        "{stderr}"
    );
    assert!(!stderr.contains("kind-fallback"), "{stderr}");
    assert_eq!(tree.read_string(EPOCHS_REL)?, "{}");
    assert_eq!(tree.read_string(GRANTS_REL)?, r#"{"rows":[]}"#);
    Ok(())
}

#[test]
fn existing_sibling_crab_is_refreshed_using_target_qualified_layout() -> TestResult {
    check_existing_sibling_crab_is_refreshed()
}

fn write_fake_cargo(tree: &TempTree, crab: &Path) -> TestResult<(PathBuf, PathBuf)> {
    let cargo = tree.path().join("fake-cargo.sh");
    let log = tree.path().join("cargo-args.txt");
    let script = format!(
        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" >\"{}\"\nprintf 'fresh-crab' >\"{}\"\n",
        log.display(),
        crab.display()
    );
    fs::write(&cargo, script)?;
    let mut permissions = fs::metadata(&cargo)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&cargo, permissions)?;
    Ok((cargo, log))
}

fn check_existing_sibling_crab_is_refreshed() -> TestResult {
    let tree = TempTree::new("refresh")?;
    tree.write("repo/Cargo.toml", "[workspace]\n")?;
    tree.write("adapter.so", "adapter")?;
    let gate = tree
        .path()
        .join("target/x86_64-unknown-linux-gnu/debug/gate");
    let crab = tree
        .path()
        .join("target/x86_64-unknown-linux-gnu/debug/crab");
    tree.write("target/x86_64-unknown-linux-gnu/debug/gate", "gate")?;
    tree.write("target/x86_64-unknown-linux-gnu/debug/crab", "stale-crab")?;
    let (cargo, log) = write_fake_cargo(&tree, &crab)?;
    refresh_crab_with(
        &cargo,
        &tree.path().join("repo"),
        &tree.path().join("adapter.so"),
        &gate,
        &crab,
    )?;
    assert_eq!(fs::read_to_string(&crab)?, "fresh-crab");
    let args = fs::read_to_string(&log)?;
    let expected = format!(
        "--target-dir\n{}\n--target\nx86_64-unknown-linux-gnu\n",
        tree.path().join("target").display()
    );
    assert!(args.ends_with(&expected), "{args}");
    Ok(())
}
