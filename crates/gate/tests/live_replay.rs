//! Live end-to-end tests of shipped `gate run` authority promotion and
//! `Kind::Crate` forced `ProductCode` replay.
#![cfg(target_os = "linux")]

use std::fs;

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, ExpectedBindings, Grant};

#[path = "live_replay/support.rs"]
mod support;

use support::{
    ADAPTER_HEX, CORE_CAP, EPOCHS_REL, GRANTS_REL, MANIFEST_REL, STAGE_VERSION, TempTree,
    TestResult, build_live_corpus, current_pin, run_gate,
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
