use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, Hash, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    String(String),
    #[serde(skip)]
    Background(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Phase {
    Pending,
    Running { generation: u64, retried: bool },
    CanceledRace,
    RetryingRead,
    Committed,
    CircuitIsolated,
}

#[derive(Clone, Copy)]
pub(super) enum Failure {
    Read,
    Effect,
    Isolated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DocumentState {
    pub path: String,
    pub version: i32,
    pub generation: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Context {
    pub documents: Vec<DocumentState>,
    pub settings: u64,
    pub previous_result_id: Option<String>,
    pub(super) document_epoch: u64,
}

#[derive(Clone, Debug)]
pub(super) struct Record {
    pub seq: u64,
    pub phase: Phase,
    pub documents: Vec<DocumentState>,
    pub settings: u64,
    pub previous_result_id: Option<String>,
    pub(super) document_epoch: u64,
    cancelled: Option<Arc<AtomicBool>>,
}

#[cfg_attr(test, derive(Clone))]
#[derive(Default)]
pub(super) struct Requests {
    next: u64,
    live: HashMap<Id, Record>,
}

impl Requests {
    #[cfg(test)]
    pub fn accept(&mut self, id: Id) -> Option<u64> {
        self.accept_with(id, Context::default())
    }

    pub fn accept_with(&mut self, id: Id, context: Context) -> Option<u64> {
        self.next = self.next.checked_add(1)?;
        let std::collections::hash_map::Entry::Vacant(entry) = self.live.entry(id) else {
            return None;
        };
        let seq = self.next;
        entry.insert(Record {
            seq,
            phase: Phase::Pending,
            documents: context.documents,
            settings: context.settings,
            previous_result_id: context.previous_result_id,
            document_epoch: context.document_epoch,
            cancelled: None,
        });
        Some(seq)
    }

    pub fn dispatch(&mut self, id: &Id, seq: u64, generation: u64) {
        let Some(record) = self.live.get_mut(id) else {
            return;
        };
        if record.seq != seq {
            return;
        }
        if let phase @ (Phase::Pending | Phase::RetryingRead) = &mut record.phase {
            let retried = *phase == Phase::RetryingRead;
            *phase = Phase::Running {
                generation,
                retried,
            };
        }
    }

    pub fn watch(&mut self, id: &Id, cancelled: Arc<AtomicBool>) {
        if let Some(record) = self.live.get_mut(id) {
            record.cancelled = Some(cancelled);
        }
    }

    pub fn cancelled(&self) -> Option<Id> {
        self.live.iter().find_map(|(id, record)| {
            record
                .cancelled
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
                .then(|| id.clone())
        })
    }

    pub fn cancel(&mut self, id: &Id) -> Option<u64> {
        let record = self.live.get_mut(id)?;
        record.phase = Phase::CanceledRace;
        let seq = record.seq;
        self.live.remove(id);
        Some(seq)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = Id> {
        self.live.drain().map(|(id, _)| id)
    }

    pub(super) fn running(&mut self, id: &Id, seq: u64, generation: u64) -> Option<&mut Phase> {
        let record = self.live.get_mut(id)?;
        (record.seq == seq
            && matches!(record.phase, Phase::Running { generation: g, .. } if g == generation))
        .then_some(&mut record.phase)
    }

    #[cfg(test)]
    pub fn complete(&mut self, id: &Id, seq: u64, generation: u64) -> bool {
        self.finish(id, seq, generation).is_some()
    }

    pub fn finish(&mut self, id: &Id, seq: u64, generation: u64) -> Option<Record> {
        self.running(id, seq, generation)?;
        self.live.remove(id)
    }

    pub fn failure(
        &mut self,
        id: &Id,
        seq: u64,
        generation: u64,
        failure: Failure,
    ) -> Option<Phase> {
        let retry = {
            let phase = self.running(id, seq, generation)?;
            if matches!(failure, Failure::Read)
                && matches!(phase, Phase::Running { retried: false, .. })
            {
                *phase = Phase::RetryingRead;
                true
            } else {
                false
            }
        };
        if retry {
            return Some(Phase::RetryingRead);
        }
        self.live.remove(id);
        Some(if matches!(failure, Failure::Isolated) {
            Phase::CircuitIsolated
        } else {
            Phase::Committed
        })
    }

    #[cfg(test)]
    pub fn record(&self, id: &Id) -> Option<&Record> {
        self.live.get(id)
    }
}

#[cfg_attr(test, derive(Clone))]
#[derive(Default)]
pub(super) struct Circuit(HashMap<blake3::Hash, Vec<Instant>>);

impl Circuit {
    pub fn isolated(&self, key: impl FnOnce() -> blake3::Hash) -> bool {
        !self.0.is_empty() && self.0.get(&key()).is_some_and(|times| times.len() == 3)
    }

    pub fn fail(&mut self, key: blake3::Hash, now: Instant) -> bool {
        let recent = |t: &Instant| now.duration_since(*t) < Duration::from_secs(60);
        self.0
            .retain(|_, times| times.len() == 3 || times.last().is_some_and(recent));
        let times = self.0.entry(key).or_default();
        if times.len() < 3 {
            times.retain(recent);
            times.push(now);
        }
        times.len() == 3
    }
}
