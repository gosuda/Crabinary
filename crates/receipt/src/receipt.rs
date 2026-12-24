//! The record attached to every result.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::capability::Uses;
use crate::digest::Digest;
use crate::keys::{Pin, UnitKey};
use crate::lane::{FrontLane, GenerationLane};
use crate::request::RequestDigest;
use crate::snapshot::{Origin, Snapshot};

/// One output file of a unit and the SHA-256 of its bytes (D51).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputFile {
    path: String,
    digest: Digest,
}

impl OutputFile {
    /// Returns the output at `path` with `digest`.
    #[must_use]
    pub fn new(path: String, digest: Digest) -> OutputFile {
        OutputFile { path, digest }
    }

    /// The output path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The SHA-256 of the output bytes.
    #[must_use]
    pub fn digest(&self) -> Digest {
        self.digest
    }
}

/// The profile facts that a unit receipt names for validation against a
/// Cargo `compiler-artifact` message (D51).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFacts {
    name: String,
    opt_level: String,
    debuginfo: String,
    test: bool,
}

impl ProfileFacts {
    /// Returns the profile facts for one unit.
    #[must_use]
    pub fn new(name: String, opt_level: String, debuginfo: String, test: bool) -> ProfileFacts {
        ProfileFacts {
            name,
            opt_level,
            debuginfo,
            test,
        }
    }

    /// The selected profile name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The effective optimization level.
    #[must_use]
    pub fn opt_level(&self) -> &str {
        &self.opt_level
    }

    /// The effective debug information level.
    #[must_use]
    pub fn debuginfo(&self) -> &str {
        &self.debuginfo
    }

    /// Whether the unit is a test harness.
    #[must_use]
    pub fn test(&self) -> bool {
        self.test
    }
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<ProfileFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lto_requested: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lto: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    linker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    debug: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    stdlib: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<OutputFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ignored_wrappers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store_failure: Option<String>,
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
            package: None,
            target: None,
            profile: None,
            policy: None,
            lto_requested: None,
            lto: None,
            linker: None,
            debug: None,
            stdlib: Vec::new(),
            outputs: Vec::new(),
            ignored_wrappers: Vec::new(),
            store_failure: None,
        }
    }

    /// The receipt id and the digest that names its file.
    #[must_use]
    pub fn id(&self) -> ReceiptId {
        self.id
    }

    /// The front lane, or `None` when the receipt is for a command.
    #[must_use]
    pub fn front(&self) -> Option<&FrontLane> {
        self.front.as_ref()
    }

    /// The generation lane, or `None` when the receipt is for a command.
    #[must_use]
    pub fn generation(&self) -> Option<&GenerationLane> {
        self.generation.as_ref()
    }

    /// The sorted grant identities relied on by the unit.
    #[must_use]
    pub fn used_grants(&self) -> &Uses {
        &self.grants
    }

    /// The package identity `<name>@<version>` of a unit receipt.
    #[must_use]
    pub fn package(&self) -> Option<&str> {
        self.package.as_deref()
    }

    /// The crate name of a unit receipt.
    #[must_use]
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// The profile facts of a unit receipt.
    #[must_use]
    pub fn profile(&self) -> Option<&ProfileFacts> {
        self.profile.as_ref()
    }

    /// The request policy value of a unit receipt.
    #[must_use]
    pub fn policy(&self) -> Option<&str> {
        self.policy.as_deref()
    }

    /// The requested LTO mode.
    #[must_use]
    pub fn lto_requested(&self) -> Option<&str> {
        self.lto_requested.as_deref()
    }

    /// The performed LTO mode.
    #[must_use]
    pub fn lto(&self) -> Option<&str> {
        self.lto.as_deref()
    }

    /// The linker named by a unit receipt.
    #[must_use]
    pub fn linker(&self) -> Option<&str> {
        self.linker.as_deref()
    }

    /// The debug section kind emitted for the unit.
    #[must_use]
    pub fn debug(&self) -> Option<&str> {
        self.debug.as_deref()
    }

    /// The prebuilt standard library rlibs named by a unit receipt.
    #[must_use]
    pub fn stdlib(&self) -> &[String] {
        &self.stdlib
    }

    /// The output files and digests of a unit.
    #[must_use]
    pub fn outputs(&self) -> &[OutputFile] {
        &self.outputs
    }

    /// The compiler wrapper settings that this command ignored.
    #[must_use]
    pub fn ignored_wrappers(&self) -> &[String] {
        &self.ignored_wrappers
    }

    /// The store failure path recorded by a unit receipt.
    #[must_use]
    pub fn store_failure(&self) -> Option<&str> {
        self.store_failure.as_deref()
    }

    /// Names the unit package, target and profile.
    #[must_use]
    pub fn with_unit_identity(
        mut self,
        package: String,
        target: String,
        profile: ProfileFacts,
    ) -> Receipt<O> {
        self.package = Some(package);
        self.target = Some(target);
        self.profile = Some(profile);
        self
    }

    /// Records the request policy value.
    #[must_use]
    pub fn with_policy(mut self, policy: String) -> Receipt<O> {
        self.policy = Some(policy);
        self
    }

    /// Records the requested and performed LTO modes.
    #[must_use]
    pub fn with_lto(mut self, requested: String, performed: String) -> Receipt<O> {
        self.lto_requested = Some(requested);
        self.lto = Some(performed);
        self
    }

    /// Records the linker used by the unit.
    #[must_use]
    pub fn with_linker(mut self, linker: String) -> Receipt<O> {
        self.linker = Some(linker);
        self
    }

    /// Records the emitted debug section kind.
    #[must_use]
    pub fn with_debug(mut self, debug: String) -> Receipt<O> {
        self.debug = Some(debug);
        self
    }

    /// Records the prebuilt standard library rlibs.
    #[must_use]
    pub fn with_stdlib(mut self, stdlib: Vec<String>) -> Receipt<O> {
        self.stdlib = stdlib;
        self
    }

    /// Records the unit outputs and their digests.
    #[must_use]
    pub fn with_outputs(mut self, outputs: Vec<OutputFile>) -> Receipt<O> {
        self.outputs = outputs;
        self
    }

    /// Records the ignored compiler wrapper setting names.
    #[must_use]
    pub fn with_ignored_wrappers(mut self, ignored_wrappers: Vec<String>) -> Receipt<O> {
        self.ignored_wrappers = ignored_wrappers;
        self
    }

    /// Records the store failure path.
    #[must_use]
    pub fn with_store_failure(mut self, path: String) -> Receipt<O> {
        self.store_failure = Some(path);
        self
    }
}

#[cfg(test)]
mod tests;
