//! Capabilities, their owners and the used set.

use std::path::PathBuf;

use crate::canonical;
use crate::digest::Digest;
use crate::grant::Binding;
use crate::keys::UnitKey;
use serde::{Deserialize, Serialize};

/// The eight stages and the three tools. The domain is fixed (D38).
/// The variants are in the byte order of their names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Owner {
    /// Stage `assemble`.
    Assemble,
    /// Stage `body`.
    Body,
    /// Tool `doc`.
    Doc,
    /// Stage `execute`.
    Execute,
    /// Tool `format`.
    Format,
    /// Stage `generate`.
    Generate,
    /// Stage `instantiate`.
    Instantiate,
    /// Tool `lint`.
    Lint,
    /// Stage `resolve`.
    Resolve,
    /// Stage `syntax`.
    Syntax,
    /// Stage `typing`.
    Typing,
}

impl Owner {
    /// Every owner, in the byte order of the names.
    pub const ALL: [Owner; 11] = [
        Owner::Assemble,
        Owner::Body,
        Owner::Doc,
        Owner::Execute,
        Owner::Format,
        Owner::Generate,
        Owner::Instantiate,
        Owner::Lint,
        Owner::Resolve,
        Owner::Syntax,
        Owner::Typing,
    ];

    const NAMES: [&'static str; 11] = [
        "assemble",
        "body",
        "doc",
        "execute",
        "format",
        "generate",
        "instantiate",
        "lint",
        "resolve",
        "syntax",
        "typing",
    ];

    /// The name of the owner in a capability string.
    #[must_use]
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

/// A string that is not `<owner>.<name>` with a known owner and a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityParseError;

impl std::fmt::Display for CapabilityParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a capability of a known owner")
    }
}

impl std::error::Error for CapabilityParseError {}

/// An owner and a name. It is ordered by the bytes of `<owner>.<name>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Capability {
    owner: Owner,
    name: Box<str>,
}

impl Capability {
    /// Returns the capability, or an error for an empty name.
    ///
    /// # Errors
    ///
    /// The name is empty.
    pub fn new(owner: Owner, name: &str) -> Result<Capability, CapabilityParseError> {
        if name.is_empty() {
            return Err(CapabilityParseError);
        }
        Ok(Capability {
            owner,
            name: name.into(),
        })
    }

    /// The stage or tool that handles this capability.
    #[must_use]
    pub fn owner(&self) -> Owner {
        self.owner
    }

    /// The name after the first `.`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl std::str::FromStr for Capability {
    type Err = CapabilityParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (owner, name) = text.split_once('.').ok_or(CapabilityParseError)?;
        let owner = Owner::ALL
            .into_iter()
            .find(|candidate| candidate.name() == owner)
            .ok_or(CapabilityParseError)?;
        Capability::new(owner, name)
    }
}

impl TryFrom<String> for Capability {
    type Error = CapabilityParseError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Capability> for String {
    fn from(capability: Capability) -> String {
        format!("{}.{}", capability.owner.name(), capability.name)
    }
}

/// A `Uses` sequence that is not strictly increasing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsesParseError;

impl std::fmt::Display for UsesParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("used grants are not strictly increasing")
    }
}

impl std::error::Error for UsesParseError {}

fn binding_bytes(binding: &Binding) -> Vec<u8> {
    canonical::to_vec(binding).unwrap_or_else(|_| format!("{binding:?}").into_bytes())
}

fn cmp_used(left: &(Capability, Binding), right: &(Capability, Binding)) -> std::cmp::Ordering {
    left.0
        .cmp(&right.0)
        .then_with(|| binding_bytes(&left.1).cmp(&binding_bytes(&right.1)))
}

/// The grants a unit used, sorted and distinct.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "Vec<(Capability, Binding)>",
    into = "Vec<(Capability, Binding)>"
)]
pub struct Uses(Vec<(Capability, Binding)>);

impl Uses {
    /// Returns the set of `used_grants`.
    #[must_use]
    pub fn new(mut used_grants: Vec<(Capability, Binding)>) -> Uses {
        used_grants.sort_unstable_by(cmp_used);
        used_grants.dedup();
        Uses(used_grants)
    }

    /// The used grants in order.
    #[must_use]
    pub fn as_slice(&self) -> &[(Capability, Binding)] {
        &self.0
    }
}

impl TryFrom<Vec<(Capability, Binding)>> for Uses {
    type Error = UsesParseError;

    fn try_from(used_grants: Vec<(Capability, Binding)>) -> Result<Uses, UsesParseError> {
        if used_grants
            .windows(2)
            .all(|pair| cmp_used(&pair[0], &pair[1]) == std::cmp::Ordering::Less)
        {
            Ok(Uses(used_grants))
        } else {
            Err(UsesParseError)
        }
    }
}

impl From<Uses> for Vec<(Capability, Binding)> {
    fn from(uses: Uses) -> Vec<(Capability, Binding)> {
        uses.0
    }
}

/// A capability miss for one unit key, with the sources the session read (D21, D51).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct CapabilityMiss {
    unit_key: UnitKey,
    capability: Capability,
    sources: Vec<(PathBuf, Digest)>,
}

impl<'de> Deserialize<'de> for CapabilityMiss {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            unit_key: UnitKey,
            capability: Capability,
            sources: Vec<(PathBuf, Digest)>,
        }

        let wire = Wire::deserialize(deserializer)?;
        if !wire.sources.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(serde::de::Error::custom(
                "capability miss sources are not strictly increasing",
            ));
        }
        Ok(CapabilityMiss {
            unit_key: wire.unit_key,
            capability: wire.capability,
            sources: wire.sources,
        })
    }
}

impl CapabilityMiss {
    /// Returns the miss, with sources sorted by path and digest and deduplicated.
    #[must_use]
    pub fn new(
        unit_key: UnitKey,
        capability: Capability,
        mut sources: Vec<(PathBuf, Digest)>,
    ) -> CapabilityMiss {
        sources.sort();
        sources.dedup();
        CapabilityMiss {
            unit_key,
            capability,
            sources,
        }
    }

    /// The launch key of the unit.
    #[must_use]
    pub fn unit_key(&self) -> UnitKey {
        self.unit_key
    }

    /// The missed capability.
    #[must_use]
    pub fn capability(&self) -> &Capability {
        &self.capability
    }

    /// The path and digest of each source the session read, in sorted order.
    #[must_use]
    pub fn sources(&self) -> &[(PathBuf, Digest)] {
        &self.sources
    }

    /// Consumes the miss into its launch key, capability and sorted source list.
    #[must_use]
    pub fn into_parts(self) -> (UnitKey, Capability, Vec<(PathBuf, Digest)>) {
        (self.unit_key, self.capability, self.sources)
    }

    /// A match requires every recorded source to still have its recorded digest.
    pub fn matches(&self, digest_of: impl Fn(&std::path::Path) -> Option<Digest>) -> bool {
        self.sources
            .iter()
            .all(|(path, digest)| digest_of(path) == Some(*digest))
    }
}

impl From<(UnitKey, Capability, Vec<(PathBuf, Digest)>)> for CapabilityMiss {
    fn from(parts: (UnitKey, Capability, Vec<(PathBuf, Digest)>)) -> CapabilityMiss {
        CapabilityMiss::new(parts.0, parts.1, parts.2)
    }
}

/// The S1 `generate.*` capability names and construct table.
pub mod generate;
/// The requested LTO mode of a unit.
pub mod lto;

#[cfg(test)]
mod lto_tests;
#[cfg(test)]
mod tests;

pub use generate::{
    GENERATE_ARCH_FEATURES, GENERATE_CAPABILITY_NAMES, GENERATE_CONSTRUCT_CAPABILITIES,
    capability_for_generate_construct, generate_arch_capability, generate_debug_vars_capability,
    generate_named_capability,
};
pub use lto::{LtoRequested, lto_requested, lto_required};
