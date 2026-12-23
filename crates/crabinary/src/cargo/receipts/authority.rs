//! Live authority checks for collected unit receipts (D20, D51).

use std::collections::BTreeSet;
use std::path::Path;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::keys::Pin;

use super::parse_unit_receipt;

fn binding_bytes(binding: &receipt::grant::Binding) -> Vec<u8> {
    canonical::to_vec(binding).unwrap_or_default()
}

fn unit_grants_effective(
    receipts: &Path,
    unit_key: &str,
    effective: &BTreeSet<(Capability, Vec<u8>)>,
) -> bool {
    let path = receipts.join(format!("{unit_key}.json"));
    let Some(receipt) = std::fs::read(path)
        .ok()
        .and_then(|bytes| parse_unit_receipt(&bytes))
    else {
        return false;
    };
    receipt
        .used_grants()
        .as_slice()
        .iter()
        .all(|(capability, binding)| {
            effective.contains(&(capability.clone(), binding_bytes(binding)))
        })
}

/// Checks every used grant identity in the collected unit receipts against the
/// live revocation ledger under its shared lock (D51).
#[must_use]
pub fn used_grants_effective(pin: Pin, receipts: &Path, unit_keys: &BTreeSet<String>) -> bool {
    let Ok(grants) = crate::live_grants(pin) else {
        return false;
    };
    let lookup = receipt::revoke::lookup(&grants);
    let effective: BTreeSet<(Capability, Vec<u8>)> = lookup
        .effective
        .iter()
        .map(|grant| (grant.capability().clone(), binding_bytes(grant.binding())))
        .collect();
    unit_keys
        .iter()
        .all(|unit_key| unit_grants_effective(receipts, unit_key, &effective))
}
