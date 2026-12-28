use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, ExpectedBindings, Grant, GrantTable};
use receipt::keys::Pin;

use super::{promote, verify_authority};
use crate::compare::Corpus;
use crate::fixture::{Scratch, population};
use crate::manifest::Kind;
use crate::reconcile;
use crate::run::{Lane, Mode, Outcome, OutcomeKind, Pair, Prepared, Request};

const EPOCHS: &str = "crates/gate/corpus/epochs.json";
const MANIFEST: &str = "crates/gate/corpus/manifest.json";
const VERSIONS: &str = "crates/gate/corpus/stage_versions.json";
const TABLE: &str = "crates/crabinary/grants.json";

fn test_pin(tag: &[u8]) -> Pin {
    Pin::new(Digest::of(tag))
}

fn ok_outcome(lane: Lane) -> Outcome {
    Outcome {
        exit_status: 0,
        kind: OutcomeKind::Ok,
        lane,
        panic: None,
        stdout: String::new(),
    }
}

fn agreeing_pair(id: &str) -> Pair {
    Pair {
        id: id.to_owned(),
        reference: ok_outcome(Lane::ReferenceCode),
        candidate: ok_outcome(Lane::ProductCode),
    }
}

fn shipped_tree() -> (Scratch, Digest, Digest) {
    let scratch = Scratch::new();
    let manifest_bytes = r#"{"cases":[]}"#;
    scratch.write(MANIFEST, manifest_bytes);
    let manifest_digest = canonical::digest_json(manifest_bytes.as_bytes()).unwrap();
    let pop_bytes = population("generate.core", &[]);
    scratch.write(
        "crates/gate/corpus/population/generate.core.json",
        &pop_bytes,
    );
    let pop_digest = canonical::digest_json(pop_bytes.as_bytes()).unwrap();
    scratch.write(VERSIONS, r#"{"generate":"0.1.71","syntax":"0.1.0"}"#);
    scratch.write(EPOCHS, "{}");
    scratch.write(TABLE, r#"{"rows":[]}"#);
    (scratch, manifest_digest, pop_digest)
}

fn qualifying_prepared(
    scratch: &Scratch,
    manifest: Digest,
    population: Digest,
    gen_count: usize,
    with_crate: bool,
) -> Prepared {
    let mut qualifying = Vec::new();
    let mut pairs = Vec::new();
    if with_crate {
        let id = "crates/demo-0.1.0.crate".to_owned();
        qualifying.push((id.clone(), Kind::Crate));
        pairs.push(agreeing_pair(&id));
    }
    for seed in 0..gen_count {
        let id = format!("generated/{seed}.rs");
        qualifying.push((id.clone(), Kind::Generated));
        pairs.push(agreeing_pair(&id));
    }
    Prepared {
        pairs,
        sliced_from: None,
        corpus: Corpus {
            manifest,
            population,
            qualifying,
        },
        directory: scratch.path().join("crates/gate/corpus"),
        shipped: true,
    }
}

fn make_request(scratch: &Scratch, mode: Mode) -> Request<'_> {
    Request {
        root: scratch.path(),
        manifest: scratch.path().join(MANIFEST),
        capability: "generate.core".parse().unwrap(),
        mode,
        results: None,
    }
}

fn foreign_and_other_rows(pin: Pin, manifest: Digest, pop: Digest) -> GrantTable {
    let core: Capability = "generate.core".parse().unwrap();
    let keep: Capability = "syntax.keep".parse().unwrap();
    let arm_binding = Binding::new(
        pin,
        "aarch64-unknown-linux-gnu".to_owned(),
        manifest,
        pop,
        "0.1.71".to_owned(),
        4,
    );
    let keep_binding = Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        manifest,
        pop,
        "0.1.0".to_owned(),
        1,
    );
    GrantTable::new([(core, arm_binding), (keep, keep_binding)])
}

#[test]
fn shipped_promote_writes_epoch_one_and_preserves_other_rows_and_targets() {
    check_shipped_promote_writes_epoch_one();
}

fn check_shipped_promote_writes_epoch_one() {
    let (scratch, manifest, pop) = shipped_tree();
    let pin = test_pin(b"pin-1");
    let initial = foreign_and_other_rows(pin, manifest, pop).to_vec().unwrap();
    scratch.write(TABLE, &String::from_utf8(initial).unwrap());
    let prepared = qualifying_prepared(&scratch, manifest, pop, 20, true);
    promote(&make_request(&scratch, Mode::Promote), &prepared, pin).unwrap();

    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":1}"#);
    let core: Capability = "generate.core".parse().unwrap();
    let expected_binding = Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        manifest,
        pop,
        "0.1.71".to_owned(),
        1,
    );
    let expected = ExpectedBindings::new([(core.clone(), expected_binding.clone())]);
    let grants = Grant::parse(&scratch.read(TABLE), &pin, &expected).unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].capability(), &core);
    assert_eq!(grants[0].binding(), &expected_binding);
    let parsed_table: GrantTable = canonical::from_slice(&scratch.read(TABLE)).unwrap();
    let targets: Vec<_> = parsed_table
        .capability_targets()
        .map(|(cap, target)| (String::from(cap.clone()), target.to_owned()))
        .collect();
    assert_eq!(
        targets,
        vec![
            (
                "generate.core".to_owned(),
                "aarch64-unknown-linux-gnu".to_owned()
            ),
            ("generate.core".to_owned(), BOOTSTRAP_TARGET.to_owned()),
            ("syntax.keep".to_owned(), BOOTSTRAP_TARGET.to_owned()),
        ]
    );
}

#[test]
fn failed_shipped_promote_leaves_epochs_and_grants_untouched() {
    check_failed_shipped_promote_leaves_files_untouched();
}

fn check_failed_shipped_promote_leaves_files_untouched() {
    let (scratch, manifest, pop) = shipped_tree();
    let pin = test_pin(b"pin-1");
    let before_epochs = scratch.read(EPOCHS);
    let before_table = scratch.read(TABLE);

    let too_small = qualifying_prepared(&scratch, manifest, pop, 19, true);
    let err = promote(&make_request(&scratch, Mode::Promote), &too_small, pin).unwrap_err();
    assert_eq!(err.code, 1);
    assert_eq!(scratch.read(EPOCHS), before_epochs);
    assert_eq!(scratch.read(TABLE), before_table);

    let mut differing = qualifying_prepared(&scratch, manifest, pop, 20, true);
    differing.pairs[0].candidate.kind = OutcomeKind::Fallback;
    differing.pairs[0].candidate.exit_status = 101;
    let err = promote(&make_request(&scratch, Mode::Promote), &differing, pin).unwrap_err();
    assert_eq!(err.code, 1);
    assert_eq!(scratch.read(EPOCHS), before_epochs);
    assert_eq!(scratch.read(TABLE), before_table);
}

#[test]
fn unchanged_revalidation_keeps_epoch_and_withdrawal_or_rebind_increments_once() {
    check_epoch_lifecycle();
}

fn check_epoch_lifecycle() {
    let (scratch, manifest, pop) = shipped_tree();
    let pin = test_pin(b"pin-1");
    let prepared = qualifying_prepared(&scratch, manifest, pop, 20, true);
    let req = make_request(&scratch, Mode::Promote);

    promote(&req, &prepared, pin).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":1}"#);
    let first_table = scratch.read(TABLE);

    promote(&req, &prepared, pin).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":1}"#);
    assert_eq!(scratch.read(TABLE), first_table);

    let withdraw_req = reconcile::Request {
        root: scratch.path(),
        pin,
        withdraw: vec!["generate.core".parse().unwrap()],
        verify_authority: false,
    };
    assert_eq!(reconcile::reconcile(&withdraw_req).unwrap().len(), 1);
    assert_eq!(scratch.read(TABLE), br#"{"rows":[]}"#);
    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":1}"#);

    promote(&req, &prepared, pin).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":2}"#);
    promote(&req, &prepared, pin).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":2}"#);

    scratch.write(VERSIONS, r#"{"generate":"0.1.72","syntax":"0.1.0"}"#);
    promote(&req, &prepared, pin).unwrap();
    assert_eq!(scratch.read(EPOCHS), br#"{"generate.core":3}"#);
}

#[test]
fn shipped_verify_authority_checks_explicit_epoch_and_leaves_files_untouched() {
    check_shipped_verify_authority();
}

fn check_shipped_verify_authority() {
    let (scratch, manifest, pop) = shipped_tree();
    let pin = test_pin(b"pin-1");
    let prepared = qualifying_prepared(&scratch, manifest, pop, 20, true);
    promote(&make_request(&scratch, Mode::Promote), &prepared, pin).unwrap();
    let committed_table = scratch.read(TABLE);

    let verify_req = make_request(&scratch, Mode::VerifyAuthority);
    verify_authority(&verify_req, &prepared, pin).unwrap();
    assert_eq!(scratch.read(TABLE), committed_table);

    let wrong_pin = verify_authority(&verify_req, &prepared, test_pin(b"pin-2")).unwrap_err();
    assert_eq!(wrong_pin.code, 1);

    scratch.write(EPOCHS, "{}");
    let missing_epoch = verify_authority(&verify_req, &prepared, pin).unwrap_err();
    assert_eq!(missing_epoch.code, 1);
    assert!(missing_epoch.message.contains("explicit epoch"));
    assert_eq!(scratch.read(EPOCHS), b"{}");
    assert_eq!(scratch.read(TABLE), committed_table);
}

#[test]
fn unsorted_grant_table_is_refused_in_promote_and_verify() {
    check_unsorted_grant_table_is_refused();
}

fn check_unsorted_grant_table_is_refused() {
    let (scratch, manifest, pop) = shipped_tree();
    let pin = test_pin(b"pin-1");
    let prepared = qualifying_prepared(&scratch, manifest, pop, 20, true);
    let corpus_hex = manifest.to_hex();
    let pop_hex = pop.to_hex();
    let pin_hex = pin.digest().to_hex();
    let row_b = format!(
        r#"{{"binding":{{"corpus":"{corpus_hex}","epoch":1,"pin":"{pin_hex}","population":"{pop_hex}","stage_version":"0.1.0","target":"{BOOTSTRAP_TARGET}"}},"capability":"syntax.b"}}"#
    );
    let row_a = row_b.replace("syntax.b", "syntax.a");
    scratch.write(TABLE, &format!(r#"{{"rows":[{row_b},{row_a}]}}"#));

    let err = promote(&make_request(&scratch, Mode::Promote), &prepared, pin).unwrap_err();
    assert_eq!(err.code, 2);
    let err = verify_authority(
        &make_request(&scratch, Mode::VerifyAuthority),
        &prepared,
        pin,
    )
    .unwrap_err();
    assert_eq!(err.code, 2);
}
