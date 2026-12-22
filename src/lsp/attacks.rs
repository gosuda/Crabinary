use std::collections::HashSet;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::lifecycle::{Circuit, Failure, Id, Phase, Requests};
use super::protocol::read_message;
use super::responses::rename;
use super::workers::authorize;
use crate::adapter::{RenamePayload, SnapshotHash, WorkspaceTextEdit, WorkspaceTrust};
use crate::syntax::{Change, Documents};

#[test]
fn corrupted_boundaries_never_resynchronize_on_embedded_headers() {
    for bad in [
        "",
        "-3",
        "+2",
        "1.0",
        "9999999999999999999999",
        "67108865",
        "2\r\nContent-Length: 2",
    ] {
        let bytes = format!("Content-Length: {bad}\r\n\r\n{{}}Content-Length: 2\r\n\r\n{{}}");
        assert!(read_message(&mut Cursor::new(bytes)).is_none());
    }
    let mut input = Cursor::new(b"Content-Length: 0\r\n\r\n{}Content-Length: 2\r\n\r\n{}");
    assert_eq!(read_message(&mut input).as_deref(), Some(&b""[..]));
    assert!(read_message(&mut input).is_none());

    let mut input = Cursor::new(b"Content-Length: 0\r\n\r\nContent-Length: 2\r\n\r\n{}");
    assert_eq!(read_message(&mut input).as_deref(), Some(&b""[..]));
    assert_eq!(read_message(&mut input).as_deref(), Some(&b"{}"[..]));

    let mut input = Cursor::new(b"Content-Length: 1\r\n\r\n{Content-Length: 2\r\n\r\n{}");
    assert_eq!(read_message(&mut input).as_deref(), Some(&b"{"[..]));
    assert_eq!(read_message(&mut input).as_deref(), Some(&b"{}"[..]));
}

#[test]
fn exhaustive_cancel_completion_and_worker_failure_interleavings() {
    for id in [Id::Number(4), Id::String("4".into())] {
        for step in 0..=3 {
            for fault in [
                None,
                Some(Failure::Read),
                Some(Failure::Effect),
                Some(Failure::Isolated),
            ] {
                run_ordering(&id, step, fault);
            }
        }
    }
}

fn run_ordering(id: &Id, cancel_at: u8, fault: Option<Failure>) {
    let mut requests = Requests::default();
    let seq = requests.accept(id.clone()).unwrap();
    let mut replies = 0;
    for step in 0..=3 {
        if step == cancel_at && requests.cancel(id).is_some() {
            replies += 1;
        }
        if step == 0 {
            requests.dispatch(id, seq, 11);
        }
        if step == 1
            && let Some(failure) = fault
        {
            let outcome = requests.failure(id, seq, 11, failure);
            let expected = (cancel_at > 1).then_some(match failure {
                Failure::Isolated => Phase::CircuitIsolated,
                Failure::Read => Phase::RetryingRead,
                Failure::Effect => Phase::Committed,
            });
            assert_eq!(outcome, expected);
            if outcome == Some(Phase::RetryingRead) {
                requests.dispatch(id, seq, 12);
                assert!(!requests.complete(id, seq, 11));
            } else if outcome.is_some() {
                replies += 1;
            }
        }
        if step == 2 && requests.complete(id, seq, if fault.is_some() { 12 } else { 11 }) {
            replies += 1;
        }
    }
    assert_eq!(replies, 1);
    let reused = requests.accept(id.clone()).unwrap();
    requests.dispatch(id, reused, 12);
    assert!(!requests.complete(id, seq, 12));
    assert!(requests.complete(id, reused, 12));
    assert!(!requests.complete(id, reused, 12));
}

#[derive(Clone)]
struct Trace {
    requests: Requests,
    circuit: Circuit,
    key: blake3::Hash,
    now: Instant,
    failures: Vec<Instant>,
    effect: bool,
    seq: u64,
    attempt: u64,
    phase: Phase,
    replies: u64,
}

const SHARED_ID: Id = Id::Number(4);

#[test]
fn exhaustive_three_ticket_reuse_rejects_old_replies_and_isolates_only_live_failures() {
    let mut seen = HashSet::new();
    let now = Instant::now();
    let key = blake3::hash(b"hover:input");
    for effect in [false, true] {
        for prior in 0..=2 {
            let mut circuit = Circuit::default();
            for _ in 0..prior {
                assert!(!circuit.fail(key, now));
            }
            let mut requests = Requests::default();
            let seq = requests.accept(SHARED_ID).unwrap();
            Trace {
                requests,
                circuit,
                key,
                now,
                failures: vec![now; prior],
                effect,
                seq,
                attempt: 0,
                phase: Phase::Pending,
                replies: 0,
            }
            .explore(None, &mut seen);
        }
    }
}

impl Trace {
    fn projection(&self) -> String {
        let ages = self
            .failures
            .iter()
            .map(|&then| self.now.duration_since(then).as_secs())
            .filter(|&age| age < 60)
            .map(|age| age.to_string())
            .collect::<Vec<_>>();
        let phase = match self.phase {
            Phase::Running { .. } => "Running".to_owned(),
            phase => format!("{phase:?}"),
        };
        let effect = if self.effect { "TRUE" } else { "FALSE" };
        format!(
            "<<{}, {}, {effect}, \"{phase}\", {}, <<{}>>>>",
            self.seq,
            self.attempt,
            self.replies,
            ages.join(", ")
        )
    }

    fn reject_stale(&mut self) {
        for seq in 1..=self.seq {
            for generation in 0..=1 {
                if matches!(self.phase, Phase::Running { .. })
                    && (seq, generation) == (self.seq, self.attempt)
                {
                    continue;
                }
                assert!(!self.requests.complete(&SHARED_ID, seq, generation));
                assert_eq!(
                    self.requests
                        .failure(&SHARED_ID, seq, generation, Failure::Read),
                    None
                );
            }
        }
    }

    fn explore(mut self, from: Option<&str>, seen: &mut HashSet<String>) {
        let before = self.projection();
        if let Some(from) = from {
            println!("<<\"edge\", {from}, {before}>>");
        }
        if !seen.insert(before.clone()) {
            return;
        }
        self.reject_stale();
        let terminal = matches!(self.phase, Phase::Committed | Phase::CircuitIsolated);
        assert_eq!(self.replies + u64::from(!terminal), self.seq);
        assert_eq!(
            self.circuit.isolated(|| self.key),
            self.phase == Phase::CircuitIsolated
        );
        let live = !terminal && self.phase != Phase::CanceledRace;
        assert_eq!(
            self.requests.record(&SHARED_ID).map(|r| (r.seq, r.phase)),
            live.then_some((self.seq, self.phase))
        );
        let mut visit = |next: Self| next.explore(Some(&before), seen);
        println!("<<\"edge\", {before}, {before}>>");
        if self.phase != Phase::CircuitIsolated {
            for seconds in [30, 59, 60] {
                let mut later = self.clone();
                later.now += Duration::from_secs(seconds);
                visit(later);
            }
        }
        if live {
            let mut canceled = self.clone();
            assert_eq!(canceled.requests.cancel(&SHARED_ID), Some(self.seq));
            canceled.phase = Phase::CanceledRace;
            visit(canceled);
        } else {
            assert_eq!(self.requests.cancel(&SHARED_ID), None);
        }
        self.advance(visit);
    }

    fn advance(mut self, mut visit: impl FnMut(Self)) {
        match self.phase {
            Phase::Pending | Phase::RetryingRead => {
                self.requests.dispatch(&SHARED_ID, self.seq, self.attempt);
                self.phase = Phase::Running {
                    generation: self.attempt,
                    retried: self.attempt == 1,
                };
            }
            Phase::Running { .. } => {
                let mut completed = self.clone();
                assert!(
                    completed
                        .requests
                        .complete(&SHARED_ID, self.seq, self.attempt)
                );
                completed.replies += 1;
                completed.phase = Phase::Committed;
                visit(completed);
                self.fail();
            }
            Phase::CanceledRace => {
                self.replies += 1;
                self.phase = Phase::Committed;
            }
            Phase::Committed | Phase::CircuitIsolated if self.seq < 3 => {
                self.seq = self.requests.accept(SHARED_ID).unwrap();
                self.attempt = 0;
                if self.circuit.isolated(|| self.key) {
                    self.requests.dispatch(&SHARED_ID, self.seq, 0);
                    assert_eq!(
                        self.requests
                            .failure(&SHARED_ID, self.seq, 0, Failure::Isolated),
                        Some(Phase::CircuitIsolated)
                    );
                    self.replies += 1;
                } else {
                    self.phase = Phase::Pending;
                }
                visit(self.clone());
                self.effect = !self.effect;
            }
            Phase::Committed | Phase::CircuitIsolated => return,
        }
        visit(self);
    }

    fn fail(&mut self) {
        self.failures.push(self.now);
        let isolated = self.failures.len() >= 3
            && self
                .now
                .duration_since(self.failures[self.failures.len() - 3])
                < Duration::from_secs(60);
        assert_eq!(self.circuit.fail(self.key, self.now), isolated);
        let (failure, expected) = if isolated {
            (Failure::Isolated, Phase::CircuitIsolated)
        } else if self.effect {
            (Failure::Effect, Phase::Committed)
        } else if self.attempt == 0 {
            (Failure::Read, Phase::RetryingRead)
        } else {
            (Failure::Read, Phase::Committed)
        };
        let outcome = self
            .requests
            .failure(&SHARED_ID, self.seq, self.attempt, failure);
        assert_eq!(outcome, Some(expected));
        self.phase = expected;
        if expected == Phase::RetryingRead {
            self.attempt += 1;
        } else {
            self.replies += 1;
        }
    }
}

#[test]
fn l6_one_hundred_thousand_events_preserve_documents_and_commit_once() {
    let mut docs = Documents::default();
    let mut requests = Requests::default();
    let id = Id::Number(7);
    let mut last = 0;
    let mut random = 43_u32;
    for version in 1..=10_000 {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let text = format!("fn saved_{random}() {{}}\r\n");
        docs.open("a.rs".into(), 0, String::new()).unwrap();
        docs.change(
            "a.rs",
            version,
            &[Change {
                range: None,
                text: &text,
            }],
        )
        .unwrap();
        let first = requests.accept(id.clone()).unwrap();
        requests.dispatch(&id, first, 2);
        assert_eq!(requests.cancel(&id), Some(first));
        let next = requests.accept(id.clone()).unwrap();
        assert!(last < first && first < next);
        last = next;
        requests.dispatch(&id, next, 2);
        assert!(!requests.complete(&id, first, 2));
        assert_eq!(
            requests.failure(&id, next, 2, Failure::Read),
            Some(Phase::RetryingRead)
        );
        requests.dispatch(&id, next, 3);
        assert!(!requests.complete(&id, next, 2));
        if random.is_multiple_of(2) {
            assert!(requests.complete(&id, next, 3));
        } else {
            assert_eq!(
                requests.failure(&id, next, 3, Failure::Read),
                Some(Phase::Committed)
            );
        }
        assert_eq!(docs.open["a.rs"].overlay.text(), text);
        assert!(!requests.complete(&id, next, 3));
        docs.close("a.rs");
    }
}

#[test]
fn untrusted_external_execution_and_cross_input_isolation_are_forbidden() {
    let root = std::env::current_dir().unwrap();
    assert!(authorize(&WorkspaceTrust::Untrusted, &root).is_err());
    let mut circuit = Circuit::default();
    let key = blake3::hash(b"format:secret text");
    let t = Instant::now();
    for seconds in [0, 59, 60] {
        assert!(!circuit.fail(key, t + Duration::from_secs(seconds)));
    }
    assert!(circuit.fail(key, t + Duration::from_secs(61)));
    assert!(circuit.isolated(|| key));
    assert!(!circuit.isolated(|| blake3::hash(b"format:changed")));
    assert!(!circuit.isolated(|| blake3::hash(b"check:secret text")));
}

#[test]
fn rename_refuses_same_version_reopen_and_changed_closed_file() {
    let root = std::env::temp_dir().join(format!("crabinary-rename-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("lib.rs");
    let file = path.to_str().unwrap().to_owned();
    let make = || RenamePayload {
        edits: vec![WorkspaceTextEdit {
            file: file.clone(),
            expected_file_hash: Some(SnapshotHash::hash_bytes(b"name")),
            byte_start: 0,
            byte_end: 4,
            new_text: "next".into(),
        }],
        refusal_reason: None,
    };
    let mut docs = Documents::default();
    docs.open(file.clone(), 1, "name".into()).unwrap();
    let old = Arc::clone(&docs.open);
    assert!(rename(&root, &old, &docs.open, make()).is_ok());
    docs.close(&file);
    docs.open(file.clone(), 1, "name".into()).unwrap();
    assert!(rename(&root, &old, &docs.open, make()).is_err());
    docs.close(&file);
    std::fs::write(&path, "name").unwrap();
    assert!(rename(&root, &docs.open, &docs.open, make()).is_ok());
    std::fs::write(&path, "oops").unwrap();
    assert!(rename(&root, &docs.open, &docs.open, make()).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
