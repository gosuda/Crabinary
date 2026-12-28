//! Authenticated output-index and unit-receipt lookups under [`ContainedDirectory`].

use std::collections::BTreeSet;
use std::fs::Metadata;
use std::path::Path;

use platform::artifact::file_identity;
use platform::fs::ContainedDirectory;
use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use receipt::mac::KEY_LEN;
use receipt::receipt::{Receipt, ReceiptId};
use receipt::snapshot::Saved;

use super::{ExpectedArtifact, paths_equivalent};
use crate::receipt_auth::{OUTPUT_INDEX_DOMAIN, UNIT_RECEIPT_DOMAIN, read_authenticated_record};
use crate::receipt_io::{OutputIndexEntry, index_entry_name};

pub(super) struct ReceiptAuthTree<'a> {
    pub(super) root: ContainedDirectory,
    pub(super) outputs: ContainedDirectory,
    pub(super) auth_units: ContainedDirectory,
    pub(super) auth_outputs: ContainedDirectory,
    pub(super) key: &'a [u8; KEY_LEN],
}

pub(super) fn match_output_key(
    meta: &Metadata,
    tree: &ReceiptAuthTree<'_>,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<UnitKey, String> {
    if let Ok(identity) = file_identity(meta) {
        let entry_name = index_entry_name(identity);
        if tree.outputs.open_readonly_file(&entry_name).is_ok() {
            let entry = read_authenticated_index_entry(tree, &entry_name)
                .ok_or_else(|| display_name.to_owned())?;
            return entry_matches(&entry, actual_digest, expected)
                .then_some(entry.unit_key)
                .ok_or_else(|| display_name.to_owned());
        }
    }
    lookup_copied_output(tree, actual_digest, expected, display_name)
}

fn lookup_copied_output(
    tree: &ReceiptAuthTree<'_>,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<UnitKey, String> {
    let names = tree
        .outputs
        .child_file_names()
        .map_err(|_| display_name.to_owned())?;
    let mut matched = BTreeSet::new();
    for entry_name in names {
        if let Some(unit_key) =
            match_copied_index_name(&entry_name, tree, actual_digest, expected, display_name)?
        {
            matched.insert(unit_key);
        }
    }
    (matched.len() == 1)
        .then(|| matched.into_iter().next())
        .flatten()
        .ok_or_else(|| display_name.to_owned())
}

fn match_copied_index_name(
    entry_name: &str,
    tree: &ReceiptAuthTree<'_>,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<Option<UnitKey>, String> {
    let entry =
        read_authenticated_index_entry(tree, entry_name).ok_or_else(|| display_name.to_owned())?;
    if !entry_matches(&entry, actual_digest, expected) {
        return Ok(None);
    }
    let receipt = load_authenticated_unit_receipt(tree, entry.unit_key, display_name)?;
    Ok((receipt.policy() == Some(expected.policy)).then_some(entry.unit_key))
}

fn entry_matches(
    entry: &OutputIndexEntry,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
) -> bool {
    entry.digest == actual_digest
        && entry.package == expected.pkg
        && entry.target == expected.target
        && paths_equivalent(Path::new(&entry.manifest_dir), expected.manifest_dir)
}

fn read_authenticated_index_entry(
    tree: &ReceiptAuthTree<'_>,
    entry_name: &str,
) -> Option<OutputIndexEntry> {
    let bytes = read_authenticated_record(
        &tree.outputs,
        &tree.auth_outputs,
        entry_name,
        OUTPUT_INDEX_DOMAIN,
        tree.key,
    )?;
    let entry: OutputIndexEntry = canonical::from_slice(&bytes).ok()?;
    (canonical::to_vec(&entry).ok().as_deref() == Some(bytes.as_slice())).then_some(entry)
}

pub(super) fn load_authenticated_unit_receipt(
    tree: &ReceiptAuthTree<'_>,
    unit_key: UnitKey,
    fallback_file: &str,
) -> Result<Receipt<Saved>, String> {
    let file_name = format!("{}.json", unit_key.digest().to_hex());
    let bytes = read_authenticated_record(
        &tree.root,
        &tree.auth_units,
        &file_name,
        UNIT_RECEIPT_DOMAIN,
        tree.key,
    )
    .ok_or_else(|| fallback_file.to_owned())?;
    let receipt: Receipt<Saved> =
        canonical::from_slice(&bytes).map_err(|_| fallback_file.to_owned())?;
    let canonical_bytes = canonical::to_vec(&receipt).map_err(|_| fallback_file.to_owned())?;
    if canonical_bytes != bytes || receipt.id() != (ReceiptId::Unit { unit_key }) {
        return Err(fallback_file.to_owned());
    }
    Ok(receipt)
}
