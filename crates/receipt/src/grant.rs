//! The shipped grant table and the one `Grant` constructor (D38, D40).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::canonical::{self, CanonicalError};
use crate::capability::Capability;
use crate::digest::Digest;
use crate::keys::Pin;

/// What a grant is bound to (D38).
/// Its order is field order, not the D51 order of used grants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub struct Binding {
    pin: Pin,
    corpus: Digest,
    population: Digest,
    stage_version: String,
    epoch: u64,
}

impl Binding {
    /// Returns the binding with these five values.
    #[must_use]
    pub fn new(
        pin: Pin,
        corpus: Digest,
        population: Digest,
        stage_version: String,
        epoch: u64,
    ) -> Binding {
        Binding {
            pin,
            corpus,
            population,
            stage_version,
            epoch,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Row {
    pub(crate) binding: Binding,
    pub(crate) capability: Capability,
}

/// The shipped grant table, with at most one row per capability.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GrantTable {
    rows: Vec<Row>,
}

impl GrantTable {
    /// Returns the table with one row per entry, in capability order.
    #[must_use]
    pub fn new(rows: BTreeMap<Capability, Binding>) -> GrantTable {
        let rows = rows
            .into_iter()
            .map(|(capability, binding)| Row {
                binding,
                capability,
            })
            .collect();
        GrantTable { rows }
    }

    /// The capability of each row, in table order.
    pub fn capabilities(&self) -> impl Iterator<Item = &Capability> {
        self.rows.iter().map(|row| &row.capability)
    }

    /// Returns the bytes of the table file.
    ///
    /// # Errors
    ///
    /// The table cannot be written as canonical JSON.
    pub fn to_vec(&self) -> Result<Vec<u8>, CanonicalError> {
        canonical::to_vec(self)
    }
}

/// The binding that each capability is expected to have in this build, and
/// whether `epochs.json` holds its epoch (D38).
#[derive(Clone, Debug, Default)]
pub struct ExpectedBindings(BTreeMap<Capability, (Binding, bool)>);

impl ExpectedBindings {
    /// Returns the expected bindings of capabilities with an epoch entry.
    #[must_use]
    pub fn new(bindings: BTreeMap<Capability, Binding>) -> ExpectedBindings {
        let explicit = bindings
            .into_iter()
            .map(|(capability, binding)| (capability, (binding, true)));
        ExpectedBindings(explicit.collect())
    }

    /// Adds the bindings of capabilities without an epoch entry. They give no
    /// grant until a promotion writes the entry.
    #[must_use]
    pub fn with_prospective(mut self, bindings: BTreeMap<Capability, Binding>) -> ExpectedBindings {
        let prospective = bindings
            .into_iter()
            .map(|(capability, binding)| (capability, (binding, false)));
        self.0.extend(prospective);
        self
    }

    /// The expected binding of `capability`, and whether its epoch entry exists.
    #[must_use]
    pub fn get(&self, capability: &Capability) -> Option<(&Binding, bool)> {
        self.0
            .get(capability)
            .map(|(binding, explicit)| (binding, *explicit))
    }
}

/// Why a grant table does not parse.
#[derive(Debug)]
pub enum GrantParseError {
    /// The bytes are not a canonical table with every value of every row.
    Table(CanonicalError),
    /// The rows are not strictly increasing by capability.
    Order,
}

impl std::fmt::Display for GrantParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrantParseError::Table(error) => write!(f, "grant table: {error}"),
            GrantParseError::Order => f.write_str("grant table rows are not strictly increasing"),
        }
    }
}

impl std::error::Error for GrantParseError {}

/// The authority of one capability under one binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    capability: Capability,
    binding: Binding,
}

impl Grant {
    /// The one constructor. It returns a grant for each row whose pin is `pin`
    /// and whose binding is the expected binding of its capability with an epoch
    /// entry.
    ///
    /// # Errors
    ///
    /// The bytes are not a grant table.
    pub fn parse(
        table: &[u8],
        pin: &Pin,
        expected: &ExpectedBindings,
    ) -> Result<Vec<Grant>, GrantParseError> {
        let table: GrantTable = canonical::from_slice(table).map_err(GrantParseError::Table)?;
        if !table
            .rows
            .is_sorted_by(|left, right| left.capability < right.capability)
        {
            return Err(GrantParseError::Order);
        }
        let grants = table
            .rows
            .into_iter()
            .filter(|row| {
                row.binding.pin == *pin
                    && expected.get(&row.capability) == Some((&row.binding, true))
            })
            .map(|row| Grant {
                capability: row.capability,
                binding: row.binding,
            });
        Ok(grants.collect())
    }

    /// The granted capability.
    #[must_use]
    pub fn capability(&self) -> &Capability {
        &self.capability
    }

    /// The binding of the grant.
    #[must_use]
    pub fn binding(&self) -> &Binding {
        &self.binding
    }
}

#[cfg(test)]
mod tests;
