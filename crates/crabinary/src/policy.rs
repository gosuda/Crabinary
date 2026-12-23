//! The request policy value (D51).

use std::collections::BTreeMap;

use receipt::canonical;
use receipt::digest::Digest;
use receipt::grant::Grant;

/// Computes the policy value: the SHA-256 digest of the canonical JSON
/// object with sorted keys `adapter`, `forced_lane`, `generator`,
/// `grants` and `revocations` (D51).
///
/// # Errors
///
/// The canonical JSON object cannot be written.
pub fn compute(grants: &[Grant]) -> Result<String, canonical::CanonicalError> {
    let forced_lane = std::env::var("CRABINARY_FORCE_LANE")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "none".to_owned());
    let object = BTreeMap::from([
        ("adapter", crate::ADAPTER_DIGEST.to_owned()),
        ("forced_lane", forced_lane),
        ("generator", crate::GENERATOR_VERSION.to_owned()),
        ("grants", Digest::of(crate::GRANTS).to_hex()),
        (
            "revocations",
            receipt::revoke::lookup(grants).revocations_digest.to_hex(),
        ),
    ]);
    let bytes = canonical::to_vec(&object)?;
    Ok(Digest::of(&bytes).to_hex())
}
