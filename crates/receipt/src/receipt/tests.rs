use std::io::Write;
use std::process::{Command, Stdio};

use proptest::prelude::*;
use sonic_rs::JsonValueMutTrait;

use super::{Receipt, ReceiptId};
use crate::canonical;
use crate::capability::{Capability, Owner, Uses};
use crate::digest::Digest;
use crate::grant::Binding;
use crate::keys::{Pin, UnitKey};
use crate::lane::{FrontLane, GenerationLane, LaneReason};
use crate::request::RequestDigest;
use crate::snapshot::{Saved, Snapshot};

fn capability() -> impl Strategy<Value = Capability> {
    let any_owner = (proptest::sample::select(Owner::ALL.to_vec()), ".{1,8}");
    let lint = ".{1,8}".prop_map(|name| (Owner::Lint, name));
    let fixed = proptest::sample::select(vec![
        (Owner::Format, "style".to_owned()),
        (Owner::Doc, "doctests".to_owned()),
    ]);
    prop_oneof![any_owner, lint, fixed]
        .prop_map(|(owner, name)| Capability::new(owner, &name).unwrap())
}

fn digest() -> impl Strategy<Value = Digest> {
    any::<u64>().prop_map(|seed| Digest::of(&seed.to_le_bytes()))
}

fn binding() -> impl Strategy<Value = Binding> {
    (digest(), digest(), digest(), ".{0,8}", any::<u64>()).prop_map(
        |(pin, corpus, population, stage_version, epoch)| {
            Binding::new(
                Pin::new(pin),
                "x86_64-unknown-linux-gnu".to_owned(),
                corpus,
                population,
                stage_version,
                epoch,
            )
        },
    )
}

fn reason() -> impl Strategy<Value = LaneReason> {
    ".{1,8}".prop_map(|text| LaneReason::new(&text).unwrap())
}

fn front() -> impl Strategy<Value = FrontLane> {
    let reference = reason().prop_map(|reason| FrontLane::ReferenceFront { reason });
    prop_oneof![Just(FrontLane::OwnFront), reference]
}

fn generation() -> impl Strategy<Value = GenerationLane> {
    let reference = (reason(), proptest::option::of(capability()))
        .prop_map(|(reason, capability)| GenerationLane::ReferenceCode { reason, capability });
    prop_oneof![Just(GenerationLane::ProductCode), reference]
}

fn id() -> impl Strategy<Value = ReceiptId> {
    (any::<bool>(), digest()).prop_map(|(unit, digest)| {
        if unit {
            ReceiptId::Unit {
                unit_key: UnitKey::new(digest),
            }
        } else {
            let request_digest: RequestDigest =
                sonic_rs::from_str(&format!("\"{}\"", digest.to_hex())).unwrap();
            ReceiptId::Command { request_digest }
        }
    })
}

fn receipt() -> impl Strategy<Value = Receipt<Saved>> {
    let inputs = proptest::collection::vec((".{0,8}", digest()), 0..3);
    let grants = proptest::collection::vec((capability(), binding()), 0..4);
    let hits = proptest::collection::vec(digest(), 0..3);
    let timings = proptest::collection::btree_map(".{0,8}", any::<u64>(), 0..3);
    let lanes = proptest::option::of((front(), generation()));
    (id(), inputs, lanes, grants, digest(), hits, timings).prop_map(
        |(id, inputs, lanes, grants, pin, store_hits, timings)| {
            let inputs = inputs
                .into_iter()
                .map(|(path, digest)| Snapshot::new(path, digest))
                .collect();
            let grants = Uses::new(grants);
            Receipt::new(
                id,
                inputs,
                lanes,
                grants,
                Pin::new(pin),
                store_hits,
                timings,
            )
        },
    )
}

fn check_canonical_bytes(receipt: &Receipt<Saved>) {
    let bytes = canonical::to_vec(receipt).expect("canonical bytes");
    let parsed: Receipt<Saved> = canonical::from_slice(&bytes).expect("canonical bytes parse");
    let rewritten = canonical::to_vec(&parsed).expect("canonical bytes");
    assert_eq!(rewritten, bytes);
    let line = canonical::to_line(receipt).expect("canonical line");
    assert_eq!(line.strip_suffix(b"\n"), Some(bytes.as_slice()));
    let reordered = sonic_rs::to_string_pretty(receipt).expect("pretty JSON");
    assert_eq!(bytes, jq("-jcS", reordered.as_bytes()));
    let with_newline = jq("-cS", reordered.as_bytes());
    assert_eq!(with_newline.strip_suffix(b"\n"), Some(bytes.as_slice()));
    assert_ne!(Digest::of(&with_newline), Digest::of(&bytes));
}

proptest! {
    #[test]
    fn prop_generated_receipt_bytes_match_jq_and_round_trip(receipt in receipt()) {
        check_canonical_bytes(&receipt);
    }
}

fn jq(flags: &str, input: &[u8]) -> Vec<u8> {
    let mut child = Command::new("jq")
        .args([flags, "."])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("jq starts");
    let mut stdin = child.stdin.take().expect("jq stdin");
    stdin.write_all(input).expect("jq stdin write");
    drop(stdin);
    let out = child.wait_with_output().expect("jq ends");
    assert!(out.status.success(), "jq failed");
    out.stdout
}

#[test]
fn matches_jq_on_delete_and_control_characters() {
    check_matches_jq_on_delete_and_control_characters();
}

fn check_matches_jq_on_delete_and_control_characters() {
    let text: String = (0..=0x7f_u8)
        .map(char::from)
        .chain("é\u{2028}😀".chars())
        .collect();
    let receipt = Receipt::<Saved>::new(
        ReceiptId::Unit {
            unit_key: UnitKey::new(Digest::of(b"unit")),
        },
        vec![Snapshot::new(text.clone(), Digest::of(b"input"))],
        Some((FrontLane::OwnFront, GenerationLane::ProductCode)),
        Uses::new(vec![(
            Capability::new(Owner::Lint, &text).unwrap(),
            Binding::new(
                Pin::new(Digest::of(b"pin")),
                "x86_64-unknown-linux-gnu".to_owned(),
                Digest::of(b"corpus"),
                Digest::of(b"population"),
                "1".to_owned(),
                1,
            ),
        )]),
        Pin::new(Digest::of(b"pin")),
        Vec::new(),
        [(text, 7)].into(),
    );
    let ours = canonical::to_vec(&receipt).unwrap();
    let reordered = sonic_rs::to_string_pretty(&receipt).unwrap();
    assert_eq!(ours, jq("-jcS", reordered.as_bytes()));
    let line = canonical::to_line(&receipt).unwrap();
    assert_eq!(line.strip_suffix(b"\n"), Some(ours.as_slice()));
}

#[test]
fn receipt_with_unsorted_or_duplicate_grants_is_parse_error() {
    check_receipt_with_unsorted_or_duplicate_grants_is_parse_error();
}

fn check_receipt_with_unsorted_or_duplicate_grants_is_parse_error() {
    let binding = |epoch| {
        Binding::new(
            Pin::new(Digest::of(b"pin")),
            "x86_64-unknown-linux-gnu".to_owned(),
            Digest::of(b"corpus"),
            Digest::of(b"population"),
            "1".to_owned(),
            epoch,
        )
    };
    let receipt = Receipt::<Saved>::new(
        ReceiptId::Unit {
            unit_key: UnitKey::new(Digest::of(b"unit")),
        },
        vec![Snapshot::new("input".to_owned(), Digest::of(b"input"))],
        Some((FrontLane::OwnFront, GenerationLane::ProductCode)),
        Uses::new(vec![
            (Capability::new(Owner::Lint, "clippy").unwrap(), binding(1)),
            (Capability::new(Owner::Lint, "clippy").unwrap(), binding(2)),
        ]),
        Pin::new(Digest::of(b"pin")),
        Vec::new(),
        [("elapsed".to_owned(), 7)].into(),
    );
    let bytes = canonical::to_vec(&receipt).unwrap();
    let mut value: sonic_rs::Value = sonic_rs::from_slice(&bytes).unwrap();
    {
        let grants = value["grants"].as_array_mut().expect("grants is an array");
        assert_eq!(grants.len(), 2);
        grants.swap(0, 1);
    }
    assert!(canonical::from_slice::<Receipt<Saved>>(&sonic_rs::to_vec(&value).unwrap()).is_err());
    {
        let grants = value["grants"].as_array_mut().expect("grants is an array");
        let first = grants[0].clone();
        grants[1] = first;
    }
    assert!(canonical::from_slice::<Receipt<Saved>>(&sonic_rs::to_vec(&value).unwrap()).is_err());
}
