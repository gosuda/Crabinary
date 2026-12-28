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

/// One output file recorded in a unit receipt (D51).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ReceiptOutput {
    /// SHA-256 digest of the output file bytes.
    pub digest: Digest,
    /// Output path recorded by the compiler role.
    pub path: String,
}

/// Per-unit profile metadata validated against Cargo `compiler-artifact` messages (D51).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitProfile {
    /// Normalized debuginfo setting (`"0"`, `"1"`, `"2"`, `"line-tables-only"`, or `"line-directives-only"`).
    pub debuginfo: String,
    /// Request profile name from `CRABINARY_PROFILE`.
    pub name: String,
    /// Optimization level (`"0"`, `"1"`, `"2"`, `"3"`, `"s"`, or `"z"`).
    pub opt_level: String,
    /// Whether `--test` was active for the unit.
    pub test: bool,
}

/// Metadata attached to an S1 unit receipt (D19, D45, D51).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitMetadata {
    /// Reported `"lines"` marker when `ProductCode` clamped higher requested debuginfo (D19).
    pub debug: Option<String>,
    /// Selected linker identifier (D3, D26).
    pub linker: Option<String>,
    /// Performed LTO mode for codegen units (D45).
    pub lto: Option<String>,
    /// Requested LTO mode for codegen units (D45).
    pub lto_requested: Option<String>,
    /// `CARGO_MANIFEST_DIR` of the unit (D51).
    pub manifest_dir: Option<String>,
    /// Sorted output paths and SHA-256 digests (D51).
    pub outputs: Option<Vec<ReceiptOutput>>,
    /// `<CARGO_PKG_NAME>@<CARGO_PKG_VERSION>` of the unit (D51).
    pub package: Option<String>,
    /// Request policy digest hex (D51).
    pub policy: Option<String>,
    /// Profile settings observed for the unit (D51).
    pub profile: Option<UnitProfile>,
    /// Linked prebuilt standard library `.rlib` names (D3, D9).
    pub standard_library: Option<Vec<String>>,
    /// Target crate name (`--crate-name`) of the unit (D51).
    pub target: Option<String>,
}

/// A receipt whose inputs all have the origin `O`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(bound = "O: Origin")]
pub struct Receipt<O: Origin> {
    #[serde(flatten)]
    id: ReceiptId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    debug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_status: Option<u8>,
    inputs: Vec<Snapshot<O>>,
    front: Option<FrontLane>,
    generation: Option<GenerationLane>,
    grants: Uses,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ignored_wrappers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    linker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lto: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lto_requested: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outputs: Option<Vec<ReceiptOutput>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    package: Option<String>,
    pin: Pin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<UnitProfile>,
    #[serde(
        rename = "receipt_write_failed",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    write_failed_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revocations: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    standard_library: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store_failure: Option<String>,
    store_hits: Vec<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    timings: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    units: Option<Vec<UnitKey>>,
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
            debug: None,
            exit_status: None,
            inputs,
            front,
            generation,
            grants,
            ignored_wrappers: Vec::new(),
            linker: None,
            lto: None,
            lto_requested: None,
            manifest_dir: None,
            outputs: None,
            package: None,
            pin,
            policy: None,
            profile: None,
            write_failed_path: None,
            revocations: None,
            standard_library: None,
            store_failure: None,
            store_hits,
            target: None,
            timings,
            units: None,
        }
    }

    /// Attaches S1 unit metadata fields to a unit receipt.
    #[must_use]
    pub fn with_unit_metadata(mut self, meta: UnitMetadata) -> Receipt<O> {
        self.debug = meta.debug;
        self.linker = meta.linker;
        self.lto = meta.lto;
        self.lto_requested = meta.lto_requested;
        self.manifest_dir = meta.manifest_dir;
        self.outputs = meta.outputs;
        self.package = meta.package;
        self.policy = meta.policy;
        self.profile = meta.profile;
        self.standard_library = meta.standard_library;
        self.target = meta.target;
        self
    }

    /// Attaches the request policy digest hex to a receipt.
    #[must_use]
    pub fn with_policy(mut self, policy: String) -> Receipt<O> {
        self.policy = Some(policy);
        self
    }

    /// Attaches the revocation ledger status or digest to a receipt.
    #[must_use]
    pub fn with_revocations(mut self, revocations: String) -> Receipt<O> {
        self.revocations = Some(revocations);
        self
    }

    /// Attaches ignored wrapper setting names (names only) to a receipt.
    #[must_use]
    pub fn with_ignored_wrappers(mut self, wrappers: Vec<String>) -> Receipt<O> {
        self.ignored_wrappers = wrappers;
        self
    }

    /// Recorded ignored wrapper setting names (names only).
    #[must_use]
    pub fn ignored_wrappers(&self) -> &[String] {
        &self.ignored_wrappers
    }

    /// Attaches a failed store write path to a receipt, not the separate fallback receipt destination.
    #[must_use]
    pub fn with_store_failure(mut self, path: String) -> Receipt<O> {
        self.store_failure = Some(path);
        self
    }

    /// Recorded failed store write path, not the separate fallback receipt destination.
    #[must_use]
    pub fn store_failure(&self) -> Option<&str> {
        self.store_failure.as_deref()
    }

    /// Attaches the command exit status to a command receipt.
    #[must_use]
    pub fn with_exit_status(mut self, status: u8) -> Receipt<O> {
        self.exit_status = Some(status);
        self
    }

    /// Attaches the unit key list to a command receipt.
    #[must_use]
    pub fn with_units(mut self, units: Vec<UnitKey>) -> Receipt<O> {
        self.units = Some(units);
        self
    }

    /// Records the failed receipt destination path on a fallback `stderr` command receipt (D51).
    #[must_use]
    pub fn with_receipt_write_failed(mut self, path: String) -> Receipt<O> {
        self.write_failed_path = Some(path);
        self
    }

    /// The receipt kind and key identifier.
    #[must_use]
    pub fn id(&self) -> ReceiptId {
        self.id
    }

    /// Recorded input snapshots.
    #[must_use]
    pub fn inputs(&self) -> &[Snapshot<O>] {
        &self.inputs
    }

    /// Recorded front lane.
    #[must_use]
    pub fn front(&self) -> Option<&FrontLane> {
        self.front.as_ref()
    }

    /// Recorded generation lane.
    #[must_use]
    pub fn generation(&self) -> Option<&GenerationLane> {
        self.generation.as_ref()
    }

    /// Recorded used grants.
    #[must_use]
    pub fn grants(&self) -> &Uses {
        &self.grants
    }

    /// Embedded toolchain pin digest.
    #[must_use]
    pub fn pin(&self) -> Pin {
        self.pin
    }

    /// Recorded store hit digests.
    #[must_use]
    pub fn store_hits(&self) -> &[Digest] {
        &self.store_hits
    }

    /// Recorded request policy digest hex.
    #[must_use]
    pub fn policy(&self) -> Option<&str> {
        self.policy.as_deref()
    }

    /// Recorded `<name>@<version>` package string.
    #[must_use]
    pub fn package(&self) -> Option<&str> {
        self.package.as_deref()
    }

    /// Recorded `CARGO_MANIFEST_DIR` path string.
    #[must_use]
    pub fn manifest_dir(&self) -> Option<&str> {
        self.manifest_dir.as_deref()
    }

    /// Recorded `--crate-name` target string.
    #[must_use]
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// Recorded unit profile settings.
    #[must_use]
    pub fn profile(&self) -> Option<&UnitProfile> {
        self.profile.as_ref()
    }

    /// Recorded unit output paths and digests.
    #[must_use]
    pub fn outputs(&self) -> Option<&[ReceiptOutput]> {
        self.outputs.as_deref()
    }

    /// Recorded linked prebuilt standard-library `.rlib` names.
    #[must_use]
    pub fn standard_library(&self) -> Option<&[String]> {
        self.standard_library.as_deref()
    }

    /// Recorded command unit keys.
    #[must_use]
    pub fn units(&self) -> Option<&[UnitKey]> {
        self.units.as_deref()
    }
}

#[cfg(test)]
mod tests;
