//! The promotion of one capability into the shipped grant table (D38, D40).

use std::collections::BTreeMap;
use std::path::Path;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::grant::{Binding, GrantTable};
use receipt::keys::Pin;
use receipt::revoke::{self, Revoked};

use crate::compare::{Corpus, GatePass, adapter_digest, pass, write_packaging};
use crate::failure::{Failure, read};
use crate::reconcile::{self, Authority, VERSIONS, load_table, replace};
use crate::run::{Prepared, Request};

#[cfg(test)]
mod tests;

pub(crate) struct Promotion<'a> {
    /// The root of the tree.
    pub(crate) root: &'a Path,
    /// The files that a pass writes.
    pub(crate) authority: Authority,
    pub(crate) capability: &'a Capability,
    pub(crate) corpus: &'a Corpus,
    pub(crate) pin: Pin,
    pub(crate) revoked: &'a Revoked,
    /// The adapter digest of the packaging line; `None` writes no packaging.
    pub(crate) adapter: Option<&'a str>,
}

fn version(root: &Path, capability: &Capability) -> Result<String, Failure> {
    let path = root.join(VERSIONS);
    let mut versions: BTreeMap<String, String> =
        sonic_rs::from_slice(&read(&path)?).map_err(|error| Failure::at(&path, error))?;
    let owner = capability.owner().name();
    versions
        .remove(owner)
        .ok_or_else(|| Failure::tool(format!("no stage version for owner {owner}")))
}

impl Promotion<'_> {
    /// The epoch and binding that a pass must earn (D38): those of the present
    /// row while it is live, else the first epoch, else the stored epoch plus
    /// one.
    fn select(
        &self,
        rows: &BTreeMap<Capability, Binding>,
        stored: Option<u64>,
    ) -> Result<(u64, Binding), Failure> {
        let version = version(self.root, self.capability)?;
        let at = |epoch| {
            let corpus = self.corpus;
            let binding = Binding::new(
                self.pin,
                corpus.manifest,
                corpus.population,
                version.clone(),
                epoch,
            );
            (epoch, binding)
        };
        let Some(stored) = stored else {
            return Ok(at(1));
        };
        let current = at(stored);
        let bytes =
            canonical::to_vec(&current.1).map_err(|error| Failure::tool(error.to_string()))?;
        let live = rows.get(self.capability) == Some(&current.1)
            && !self.revoked.contains(&(self.capability.clone(), bytes));
        if live {
            return Ok(current);
        }
        let next = stored
            .checked_add(1)
            .ok_or_else(|| Failure::tool("the binding epoch overflows"))?;
        Ok(at(next))
    }

    /// Writes the row of a pass and the packaging line, unless the table already
    /// holds that row.
    fn write_row(
        &self,
        mut rows: BTreeMap<Capability, Binding>,
        binding: Binding,
    ) -> Result<(), Failure> {
        if rows.get(self.capability) == Some(&binding) {
            return Ok(());
        }
        rows.insert(self.capability.clone(), binding);
        let table = &self.authority.table;
        let bytes = GrantTable::new(rows)
            .to_vec()
            .map_err(|error| Failure::at(table, error))?;
        replace(table, &bytes)?;
        match self.adapter {
            Some(adapter) => write_packaging(self.root, adapter, &bytes),
            None => Ok(()),
        }
    }
}

/// Qualifies the selected binding and, only on a pass, writes the epoch and then
/// the row. A live row changes no byte.
pub(crate) fn promote(
    promotion: &Promotion<'_>,
    qualify: impl FnOnce(Binding) -> Result<GatePass, Failure>,
) -> Result<(), Failure> {
    let Authority { table, epochs } = &promotion.authority;
    let rows = load_table(table)?;
    let mut stored: BTreeMap<Capability, u64> =
        canonical::from_slice(&read(epochs)?).map_err(|error| Failure::at(epochs, error))?;
    let capability = promotion.capability;
    let (epoch, selected) = promotion.select(&rows, stored.get(capability).copied())?;
    let binding = qualify(selected)?.binding().clone();
    if stored.insert(capability.clone(), epoch) != Some(epoch) {
        let bytes = canonical::to_vec(&stored).map_err(|error| Failure::at(epochs, error))?;
        replace(epochs, &bytes)?;
    }
    promotion.write_row(rows, binding)
}

/// Promotes into private copies of the committed files and requires that they
/// stay equal to the committed ones (D40). Only a committed row is verified.
pub(crate) fn verify(
    promotion: &Promotion<'_>,
    qualify: impl FnOnce(Binding) -> Result<GatePass, Failure>,
) -> Result<(), Failure> {
    let committed = reconcile::committed(promotion.root);
    let private = reconcile::private_copy(promotion.root, &committed)?;
    require_row(&private.table, promotion.capability)?;
    let proposed = Promotion {
        authority: private,
        adapter: None,
        ..*promotion
    };
    promote(&proposed, qualify)?;
    require_equal(&proposed.authority, &committed)
}

fn require_row(table: &Path, capability: &Capability) -> Result<(), Failure> {
    if load_table(table)?.contains_key(capability) {
        return Ok(());
    }
    let name = String::from(capability.clone());
    Err(Failure::tool(format!(
        "{name} has no committed row to verify"
    )))
}

fn require_equal(proposed: &Authority, committed: &Authority) -> Result<(), Failure> {
    let same = read(&proposed.table)? == read(&committed.table)?
        && read(&proposed.epochs)? == read(&committed.epochs)?;
    if same {
        return Ok(());
    }
    Err(Failure::finding(
        "the committed authority files differ from the gate pass",
    ))
}

/// The revoked identities; an unreadable ledger is a tool error (D20).
fn revocations() -> Result<Revoked, Failure> {
    revoke::revoked().ok_or_else(|| Failure::tool("the revocation ledger cannot be read"))
}

/// `gate run` over the shipped corpus, promoting or verifying.
pub(crate) fn shipped(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: Pin,
    verify_only: bool,
) -> Result<(), Failure> {
    let adapter = if verify_only {
        None
    } else {
        Some(adapter_digest()?)
    };
    let revoked = revocations()?;
    let promotion = Promotion {
        root: request.root,
        authority: reconcile::committed(request.root),
        capability: &request.capability,
        corpus: &prepared.corpus,
        pin,
        revoked: &revoked,
        adapter: adapter.as_deref(),
    };
    let qualify = |binding| {
        pass(
            &request.capability,
            binding,
            &prepared.corpus,
            &prepared.pairs,
        )
    };
    if verify_only {
        verify(&promotion, qualify)
    } else {
        promote(&promotion, qualify)
    }
}
