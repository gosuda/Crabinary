//! The record attached to every result.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::capability::Uses;
use crate::digest::Digest;
use crate::keys::{Pin, UnitKey};
use crate::lane::{FrontLane, GenerationLane};
use crate::request::RequestDigest;
use crate::snapshot::{Origin, Snapshot};

/// What a receipt is for, with the digest that names its file (D51).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ReceiptId {
    /// A command receipt.
    Command {
        /// The request digest.
        request_digest: RequestDigest,
    },
    /// A unit receipt.
    Unit {
        /// The unit key.
        unit_key: UnitKey,
    },
}

/// A receipt whose inputs all have the origin `O`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(bound = "O: Origin")]
pub struct Receipt<O: Origin> {
    #[serde(flatten)]
    id: ReceiptId,
    inputs: Vec<Snapshot<O>>,
    front: Option<FrontLane>,
    generation: Option<GenerationLane>,
    grants: Uses,
    pin: Pin,
    store_hits: Vec<Digest>,
    timings: BTreeMap<String, u64>,
}

impl<O: Origin> Receipt<O> {
    /// Returns the receipt. `lanes` is `None` when no unit ran, `grants` are
    /// the grants used, `store_hits` are the keys of the records that were hit
    /// and `timings` are microseconds by name.
    #[must_use]
    pub fn new(
        id: ReceiptId,
        inputs: Vec<Snapshot<O>>,
        lanes: Option<(FrontLane, GenerationLane)>,
        grants: Uses,
        pin: Pin,
        store_hits: Vec<Digest>,
        timings: BTreeMap<String, u64>,
    ) -> Receipt<O> {
        let (front, generation) = lanes.unzip();
        Receipt {
            id,
            inputs,
            front,
            generation,
            grants,
            pin,
            store_hits,
            timings,
        }
    }
}

#[cfg(test)]
mod tests;
