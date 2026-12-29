use std::collections::BTreeMap;

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, ExpectedBindings, Grant};
use receipt::keys::Pin;
use receipt::revoke::{self, Revoked};

use super::{Promotion, promote, verify};
use crate::compare::{Corpus, pass};
use crate::failure::Failure;
use crate::fixture::{Scratch, population};
use crate::manifest::Kind;
use crate::reconcile;
use crate::run::{Lane, Outcome, OutcomeKind, Pair};

const TABLE: &str = "crates/crabinary/grants.json";
const EPOCHS: &str = "crates/gate/corpus/epochs.json";
const MANIFEST: &str = "crates/gate/corpus/manifest.json";
const PACKAGING: &str = "target/gate/packaging.txt";
const EMPTY: &str = r#"{"rows":[]}"#;
const CAPABILITY: &str = "syntax.a";
const ADAPTER: &str = "adapter digest";

fn pin() -> Pin {
    Pin::new(Digest::of(b"pin"))
}

fn population_path() -> String {
    format!("crates/gate/corpus/population/{CAPABILITY}.json")
}

/// A tree before its first promotion: no epoch and no row.
fn tree() -> Scratch {
    let scratch = Scratch::new();
    scratch.write(MANIFEST, r#"{"cases":[]}"#);
    scratch.write(
        "crates/gate/corpus/stage_versions.json",
        r#"{"syntax":"0.1.0"}"#,
    );
    scratch.write(EPOCHS, "{}");
    scratch.write(TABLE, EMPTY);
    scratch.write(&population_path(), &population(CAPABILITY, &[]));
    scratch
}

fn corpus(scratch: &Scratch) -> Corpus {
    Corpus {
        manifest: Digest::of(&scratch.read(MANIFEST)),
        population: Digest::of(&scratch.read(&population_path())),
        qualifying: vec![("generated/1.rs".to_owned(), Kind::Generated)],
    }
}

fn outcome(lane: Lane) -> Outcome {
    Outcome {
        exit_status: 0,
        kind: OutcomeKind::Ok,
        lane,
        panic: None,
        stdout: String::new(),
    }
}

/// One gate run; `agrees` decides whether the candidate matches the reference.
#[derive(Clone, Copy)]
struct Run<'a> {
    scratch: &'a Scratch,
    revoked: &'a Revoked,
    agrees: bool,
    verify: bool,
}

fn gate_run(run: Run<'_>) -> Result<(), Failure> {
    let Run {
        scratch,
        revoked,
        agrees,
        verify: verify_only,
    } = run;
    let capability = CAPABILITY.parse().unwrap();
    let corpus = corpus(scratch);
    let candidate = if agrees {
        Lane::ProductCode
    } else {
        Lane::ReferenceCode
    };
    let pairs = [Pair {
        id: "generated/1.rs".to_owned(),
        reference: outcome(Lane::ReferenceCode),
        candidate: outcome(candidate),
    }];
    let promotion = Promotion {
        root: scratch.path(),
        authority: reconcile::committed(scratch.path()),
        capability: &capability,
        corpus: &corpus,
        pin: pin(),
        revoked,
        adapter: Some(ADAPTER),
    };
    let qualify = |binding| pass(&capability, binding, &corpus, &pairs);
    if verify_only {
        verify(&promotion, qualify)
    } else {
        promote(&promotion, qualify)
    }
}

fn run<'a>(scratch: &'a Scratch, revoked: &'a Revoked) -> Run<'a> {
    Run {
        scratch,
        revoked,
        agrees: true,
        verify: false,
    }
}

/// The grants of `table` under the bindings that D38 expects of the tree of
/// `scratch`: one per capability with an epoch entry.
fn rebuilt(scratch: &Scratch, table: &[u8]) -> Vec<Grant> {
    let epochs: BTreeMap<Capability, u64> =
        receipt::canonical::from_slice(&scratch.read(EPOCHS)).unwrap();
    let corpus = corpus(scratch);
    let expected = epochs.into_iter().map(|(capability, epoch)| {
        let binding = Binding::new(
            pin(),
            BOOTSTRAP_TARGET.to_owned(),
            corpus.manifest,
            corpus.population,
            "0.1.0".to_owned(),
            epoch,
        );
        (capability, binding)
    });
    Grant::parse(table, &pin(), &ExpectedBindings::new(expected)).unwrap()
}

fn files(scratch: &Scratch) -> [Vec<u8>; 2] {
    [scratch.read(TABLE), scratch.read(EPOCHS)]
}

fn identity(table: &[u8]) -> (Capability, Vec<u8>) {
    let grants = Grant::parse(table, &pin(), &ExpectedBindings::default()).unwrap();
    assert_eq!(grants, Vec::new());
    let text = std::str::from_utf8(table).unwrap();
    let binding = text
        .strip_prefix(r#"{"rows":[{"binding":"#)
        .and_then(|rest| rest.split_once(r#","capability""#))
        .unwrap()
        .0;
    (CAPABILITY.parse().unwrap(), binding.as_bytes().to_vec())
}

#[test]
fn a_failed_qualification_writes_nothing() {
    check_a_failed_qualification_writes_nothing();
}

fn check_a_failed_qualification_writes_nothing() {
    let scratch = tree();
    let before = files(&scratch);
    let revoked = Revoked::new();
    let failure = gate_run(Run {
        agrees: false,
        ..run(&scratch, &revoked)
    })
    .unwrap_err();
    assert_eq!(failure.code, 1, "{}", failure.message);
    assert_eq!(files(&scratch), before);
    assert!(!scratch.path().join(PACKAGING).exists());
}

#[test]
fn a_first_promotion_writes_the_epoch_before_the_row() {
    check_a_first_promotion_writes_the_epoch_before_the_row();
}

fn check_a_first_promotion_writes_the_epoch_before_the_row() {
    let scratch = tree();
    let revoked = Revoked::new();
    let staged = scratch.path().join("crates/crabinary/grants.json.tmp");
    std::fs::create_dir(&staged).unwrap();
    gate_run(run(&scratch, &revoked)).unwrap_err();
    assert_eq!(scratch.read(EPOCHS), br#"{"syntax.a":1}"#);
    assert_eq!(scratch.read(TABLE), EMPTY.as_bytes());
    std::fs::remove_dir(&staged).unwrap();
    scratch.write(EPOCHS, "{}");
    gate_run(run(&scratch, &revoked)).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"syntax.a":1}"#);
    let table = scratch.read(TABLE);
    assert_eq!(rebuilt(&scratch, &table).len(), 1);
    let line = format!(
        "embedded adapter {ADAPTER} grants {}\n",
        Digest::of(&table).to_hex()
    );
    assert_eq!(scratch.read(PACKAGING), line.as_bytes());
}

#[test]
fn a_revalidation_changes_no_byte() {
    check_a_revalidation_changes_no_byte();
}

fn check_a_revalidation_changes_no_byte() {
    let scratch = tree();
    let revoked = Revoked::new();
    gate_run(run(&scratch, &revoked)).unwrap();
    let promoted = files(&scratch);
    for _ in 0..2 {
        gate_run(run(&scratch, &revoked)).unwrap();
        assert_eq!(files(&scratch), promoted);
    }
    gate_run(Run {
        verify: true,
        ..run(&scratch, &revoked)
    })
    .unwrap();
    assert_eq!(files(&scratch), promoted);
}

#[test]
fn a_revoked_identity_takes_one_new_epoch() {
    check_a_revoked_identity_takes_one_new_epoch();
}

fn check_a_revoked_identity_takes_one_new_epoch() {
    let scratch = tree();
    gate_run(run(&scratch, &Revoked::new())).unwrap();
    let [first, epochs] = files(&scratch);
    let revoked = Revoked::from([identity(&first)]);
    let failure = gate_run(Run {
        verify: true,
        ..run(&scratch, &revoked)
    })
    .unwrap_err();
    assert_eq!(failure.code, 1, "{}", failure.message);
    assert_eq!(files(&scratch), [first.clone(), epochs]);
    gate_run(run(&scratch, &revoked)).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"syntax.a":2}"#);
    let repaired = files(&scratch);
    gate_run(run(&scratch, &revoked)).unwrap();
    assert_eq!(files(&scratch), repaired);
    assert_eq!(rebuilt(&scratch, &first), Vec::new());
    assert_eq!(rebuilt(&scratch, &repaired[0]).len(), 1);
}

#[test]
fn a_ledger_revocation_filters_the_grant_until_promotion_advances_the_epoch() {
    check_a_ledger_revocation_filters_the_grant_until_promotion_advances_the_epoch();
}

fn check_a_ledger_revocation_filters_the_grant_until_promotion_advances_the_epoch() {
    let scratch = tree();
    gate_run(run(&scratch, &Revoked::new())).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"syntax.a":1}"#);
    let initial = rebuilt(&scratch, &scratch.read(TABLE));
    assert_eq!(initial.len(), 1);
    let authority = scratch.path().join("authority");
    revoke::revoke_in(
        Some(&authority),
        initial[0].capability(),
        initial[0].binding(),
        &platform::fs::Authority,
    )
    .unwrap();
    let revoked = revoke::revoked_in(&authority, &platform::fs::Authority).unwrap();
    assert_eq!(
        revoke::effective_grants(&initial, &revoked),
        Vec::<&Grant>::new()
    );
    gate_run(run(&scratch, &revoked)).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"syntax.a":2}"#);
    let live = rebuilt(&scratch, &scratch.read(TABLE));
    assert_eq!(live.len(), 1);
    assert_ne!(live[0].binding(), initial[0].binding());
    assert_eq!(revoke::effective_grants(&live, &revoked).len(), 1);
}

#[test]
fn a_changed_binding_rebinds_only_on_a_pass() {
    check_a_changed_binding_rebinds_only_on_a_pass();
}

fn check_a_changed_binding_rebinds_only_on_a_pass() {
    let scratch = tree();
    let revoked = Revoked::new();
    gate_run(run(&scratch, &revoked)).unwrap();
    let promoted = files(&scratch);
    scratch.write(&population_path(), &population(CAPABILITY, &["a/1"]));
    gate_run(Run {
        agrees: false,
        ..run(&scratch, &revoked)
    })
    .unwrap_err();
    assert_eq!(files(&scratch), promoted);
    gate_run(run(&scratch, &revoked)).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"syntax.a":2}"#);
    assert_eq!(rebuilt(&scratch, &promoted[0]), Vec::new());
    assert_eq!(rebuilt(&scratch, &scratch.read(TABLE)).len(), 1);
}

#[test]
fn verification_needs_a_committed_row() {
    check_verification_needs_a_committed_row();
}

fn check_verification_needs_a_committed_row() {
    let scratch = tree();
    let before = files(&scratch);
    let revoked = Revoked::new();
    let failure = gate_run(Run {
        verify: true,
        ..run(&scratch, &revoked)
    })
    .unwrap_err();
    assert_eq!(failure.code, 2, "{}", failure.message);
    assert_eq!(files(&scratch), before);
}

#[test]
fn promotion_and_verification_never_substitute_another_targets_row() {
    check_promotion_and_verification_never_substitute_another_targets_row();
}

fn check_promotion_and_verification_never_substitute_another_targets_row() {
    let scratch = tree();
    let revoked = Revoked::new();
    gate_run(run(&scratch, &revoked)).unwrap();
    let initial = String::from_utf8(scratch.read(TABLE)).unwrap();
    let initial_epochs = scratch.read(EPOCHS);
    let revoked_bootstrap = Revoked::from([identity(initial.as_bytes())]);
    let other = initial.replace(BOOTSTRAP_TARGET, "aarch64-unknown-linux-gnu");
    assert_ne!(initial, other);
    scratch.write(TABLE, &other);
    let verification = Run {
        verify: true,
        ..run(&scratch, &revoked)
    };
    let failure = gate_run(verification).unwrap_err();
    assert_eq!(failure.code, 2);
    assert_eq!(scratch.read(TABLE), other.as_bytes());
    gate_run(run(&scratch, &revoked)).unwrap();
    let promoted = files(&scratch);
    let rows = std::str::from_utf8(&promoted[0]).unwrap();
    assert!(rows.contains(other.strip_circumfix(r#"{"rows":["#, "]}").unwrap()));
    assert_eq!(rebuilt(&scratch, &promoted[0]).len(), 1);
    assert_eq!(promoted[1], initial_epochs);
    let request = reconcile::Request {
        root: scratch.path(),
        pin: pin(),
        withdraw: Vec::new(),
        verify_authority: true,
        adapter: None,
    };
    assert_eq!(
        reconcile::reconcile(&request).unwrap(),
        Vec::<String>::new()
    );
    gate_run(verification).unwrap();
    assert_eq!(files(&scratch), promoted);
    let failure = gate_run(run(&scratch, &revoked_bootstrap)).unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(files(&scratch), promoted);
    scratch.write(TABLE, &other);
    scratch.write(EPOCHS, "{}");
    let orphaned = files(&scratch);
    let failure = gate_run(run(&scratch, &revoked)).unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(files(&scratch), orphaned);
}
