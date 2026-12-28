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

use super::{ExpectedArtifact, VerificationError, paths_equivalent};
use crate::receipt_auth::{
    AuthRecordStatus, OUTPUT_INDEX_DOMAIN, UNIT_RECEIPT_DOMAIN, read_authenticated_record_status,
};
use crate::receipt_io::{OutputIndexEntry, index_entry_name};

pub(super) struct ReceiptAuthTree<'a> {
    pub(super) root: ContainedDirectory,
    pub(super) outputs: ContainedDirectory,
    pub(super) auth_units: ContainedDirectory,
    pub(super) auth_outputs: ContainedDirectory,
    pub(super) key: &'a [u8; KEY_LEN],
}

enum ParsedRecord<T> {
    Verified(T),
    ForeignContext,
    Invalid,
}

pub(super) fn match_output_key(
    meta: &Metadata,
    tree: &ReceiptAuthTree<'_>,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<UnitKey, VerificationError> {
    if let Ok(identity) = file_identity(meta) {
        let entry_name = index_entry_name(identity);
        if tree.outputs.open_readonly_file(&entry_name).is_ok()
            && let Some(unit_key) = match_index_entry_for_artifact(
                &entry_name,
                tree,
                actual_digest,
                expected,
                display_name,
            )?
        {
            return Ok(unit_key);
        }
    }
    lookup_copied_output(tree, actual_digest, expected, display_name)
}

fn lookup_copied_output(
    tree: &ReceiptAuthTree<'_>,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<UnitKey, VerificationError> {
    let names = tree
        .outputs
        .child_file_names()
        .map_err(|_| expected.missing_index(display_name))?;
    let mut matched = BTreeSet::new();
    for entry_name in names {
        if let Some(unit_key) = match_index_entry_for_artifact(
            &entry_name,
            tree,
            actual_digest,
            expected,
            display_name,
        )? {
            matched.insert(unit_key);
        }
    }
    (matched.len() == 1)
        .then(|| matched.into_iter().next())
        .flatten()
        .ok_or_else(|| expected.missing_index(display_name))
}

fn match_index_entry_for_artifact(
    entry_name: &str,
    tree: &ReceiptAuthTree<'_>,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<Option<UnitKey>, VerificationError> {
    let entry = match read_index_entry_status(tree, entry_name) {
        ParsedRecord::Verified(entry) => entry,
        ParsedRecord::ForeignContext => return Ok(None),
        ParsedRecord::Invalid => return Err(expected.missing_index(display_name)),
    };
    if !entry_matches(&entry, actual_digest, expected) {
        return Ok(None);
    }
    match read_unit_receipt_status(tree, entry.unit_key) {
        ParsedRecord::Verified(receipt) => {
            Ok((receipt.policy() == Some(expected.policy)).then_some(entry.unit_key))
        }
        ParsedRecord::ForeignContext => Ok(None),
        ParsedRecord::Invalid => Err(expected.missing_receipt()),
    }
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

pub(super) fn verify_neighbor_output_digest(
    tree: &ReceiptAuthTree<'_>,
    meta: &Metadata,
    actual_digest: Digest,
) -> bool {
    if let Ok(identity) = file_identity(meta) {
        let direct_name = index_entry_name(identity);
        if tree.outputs.open_readonly_file(&direct_name).is_ok()
            && entry_has_verified_digest(tree, &direct_name, actual_digest)
        {
            return true;
        }
    }
    let Ok(names) = tree.outputs.child_file_names() else {
        return false;
    };
    names
        .iter()
        .any(|name| entry_has_verified_digest(tree, name, actual_digest))
}

fn entry_has_verified_digest(
    tree: &ReceiptAuthTree<'_>,
    entry_name: &str,
    actual_digest: Digest,
) -> bool {
    let ParsedRecord::Verified(entry) = read_index_entry_status(tree, entry_name) else {
        return false;
    };
    entry.digest == actual_digest
        && matches!(
            read_unit_receipt_status(tree, entry.unit_key),
            ParsedRecord::Verified(_)
        )
}

fn read_index_entry_status(
    tree: &ReceiptAuthTree<'_>,
    entry_name: &str,
) -> ParsedRecord<OutputIndexEntry> {
    let bytes = match read_authenticated_record_status(
        &tree.outputs,
        &tree.auth_outputs,
        entry_name,
        OUTPUT_INDEX_DOMAIN,
        tree.key,
    ) {
        AuthRecordStatus::Verified(bytes) => bytes,
        AuthRecordStatus::ForeignContext => return ParsedRecord::ForeignContext,
        AuthRecordStatus::Invalid => return ParsedRecord::Invalid,
    };
    let Ok(entry) = canonical::from_slice::<OutputIndexEntry>(&bytes) else {
        return ParsedRecord::Invalid;
    };
    if canonical::to_vec(&entry).ok().as_deref() == Some(bytes.as_slice()) {
        ParsedRecord::Verified(entry)
    } else {
        ParsedRecord::Invalid
    }
}

fn read_unit_receipt_status(
    tree: &ReceiptAuthTree<'_>,
    unit_key: UnitKey,
) -> ParsedRecord<Receipt<Saved>> {
    let file_name = format!("{}.json", unit_key.digest().to_hex());
    let bytes = match read_authenticated_record_status(
        &tree.root,
        &tree.auth_units,
        &file_name,
        UNIT_RECEIPT_DOMAIN,
        tree.key,
    ) {
        AuthRecordStatus::Verified(bytes) => bytes,
        AuthRecordStatus::ForeignContext => return ParsedRecord::ForeignContext,
        AuthRecordStatus::Invalid => return ParsedRecord::Invalid,
    };
    let Ok(receipt) = canonical::from_slice::<Receipt<Saved>>(&bytes) else {
        return ParsedRecord::Invalid;
    };
    let canonical_ok = canonical::to_vec(&receipt).ok().as_deref() == Some(bytes.as_slice());
    if canonical_ok && receipt.id() == (ReceiptId::Unit { unit_key }) {
        ParsedRecord::Verified(receipt)
    } else {
        ParsedRecord::Invalid
    }
}

pub(super) fn load_authenticated_unit_receipt(
    tree: &ReceiptAuthTree<'_>,
    unit_key: UnitKey,
    fallback_file: &str,
) -> Result<Receipt<Saved>, String> {
    match read_unit_receipt_status(tree, unit_key) {
        ParsedRecord::Verified(receipt) => Ok(receipt),
        ParsedRecord::ForeignContext | ParsedRecord::Invalid => Err(fallback_file.to_owned()),
    }
}
