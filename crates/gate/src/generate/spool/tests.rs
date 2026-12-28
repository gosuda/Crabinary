//! Tests of the spool of an unfinished reference run.

use receipt::digest::Digest;

use super::Spool;
use crate::fixture::Scratch;
use crate::manifest::{Case, Kind};
use crate::run::{Lane, Outcome, OutcomeKind};

const ENTRY: &str = "target/gate/reference/generated/generated-0.rs.json";
const OUTPUT: &str = "output of the program\n";

fn program(digest: [u8; 32]) -> Case {
    Case {
        id: "generated/0.rs".to_owned(),
        kind: Kind::Generated,
        path: "generated/0.rs".to_owned(),
        digest: Digest::of(&digest),
        capabilities: Vec::new(),
        exclusion: None,
        lock: None,
        lock_digest: None,
        directives_digest: None,
    }
}

fn outcome(kind: OutcomeKind) -> Outcome {
    Outcome {
        exit_status: i32::from(kind != OutcomeKind::Ok),
        kind,
        lane: Lane::ReferenceCode,
        panic: Some("panic-location\tcrates/gate/corpus/generated/0.rs\t1\t490".to_owned()),
        stdout: OUTPUT.to_owned(),
    }
}

#[test]
fn only_the_ok_outcome_of_the_same_program_and_compiler_resumes() {
    check_only_the_ok_outcome_of_the_same_program_and_compiler_resumes();
}

fn check_only_the_ok_outcome_of_the_same_program_and_compiler_resumes() {
    let scratch = Scratch::new();
    let spool = Spool::new(scratch.path(), Digest::of(b"compiler"));
    let case = program([7; 32]);
    assert!(spool.kept(&case).is_none());

    spool.keep(&case, &outcome(OutcomeKind::Crash)).unwrap();
    assert!(spool.kept(&case).is_none());

    spool.keep(&case, &outcome(OutcomeKind::Ok)).unwrap();
    let kept = spool.kept(&case).unwrap();
    let kept = (kept.kind, kept.exit_status, kept.stdout.as_str());
    assert_eq!(kept, (OutcomeKind::Ok, 0, OUTPUT));

    let other = Spool::new(scratch.path(), Digest::of(b"another compiler"));
    assert!(other.kept(&case).is_none());
    assert!(spool.kept(&program([9; 32])).is_none());
    let entry = scratch.path().join(ENTRY);
    std::fs::write(&entry, b"{").unwrap();
    assert!(spool.kept(&case).is_none());

    spool.keep(&case, &outcome(OutcomeKind::Ok)).unwrap();
    spool.clear().unwrap();
    assert!(!entry.exists());
    spool.clear().unwrap();
}
