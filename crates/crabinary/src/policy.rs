//! The request policy value (D51) and internal role environment hygiene.

use std::collections::BTreeMap;
use std::path::Path;

use receipt::canonical;
use receipt::digest::Digest;
use receipt::grant::Grant;

/// Internal `CRABINARY_*` environment variables scrubbed before launching child processes.
pub(crate) const REMOVED_VARIABLES: [&str; 27] = [
    "CRABINARY_CAPTURE_BIN",
    "CRABINARY_CAPTURE_DIR",
    "CRABINARY_CAPTURE_MODE",
    "CRABINARY_CAPTURE_PATH_ENTRY",
    "CRABINARY_CAPTURE_RUNNER",
    "CRABINARY_CAPTURE_SOCKET",
    "CRABINARY_CAPTURE_STAGE_DIR",
    "CRABINARY_CAPTURE_TTY",
    "CRABINARY_ORIG_RUSTC",
    "CRABINARY_ORIG_RUSTDOC",
    "CRABINARY_ORIG_STORE",
    "CRABINARY_RECEIPT_AUTH_ID",
    "CRABINARY_RECEIPT_KEY_FILE",
    "CRABINARY_RUSTDOC_DOCTEST",
    "CRABINARY_RUSTDOC_REAL",
    "CRABINARY_FORCE_LANE",
    "CRABINARY_PROFILE",
    "CRABINARY_RECEIPTS",
    "CRABINARY_REQUEST_POLICY",
    "CRABINARY_ROLE",
    "CRABINARY_STORE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_NO_STORE_RUN",
];

/// Computes the policy value: the SHA-256 digest of the canonical JSON
/// object with sorted keys `adapter`, `forced_lane`, `generator`,
/// `grants` and `revocations` (D51). `authority` is the host-selected
/// revocation-authority directory; `None` records `unresolved`.
///
/// # Errors
///
/// The canonical JSON object cannot be written.
pub fn compute(
    authority: Option<&Path>,
    grants: &[Grant],
) -> Result<String, canonical::CanonicalError> {
    compute_with_revocations(authority, grants).map(|(policy, _)| policy)
}

/// Computes both the request policy hex digest and the receipt `revocations` label (D51).
///
/// # Errors
///
/// The canonical JSON object cannot be written.
pub fn compute_with_revocations(
    authority: Option<&Path>,
    grants: &[Grant],
) -> Result<(String, String), canonical::CanonicalError> {
    let forced_lane = std::env::var("CRABINARY_FORCE_LANE")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "none".to_owned());
    let lookup = receipt::revoke::lookup_in(
        authority,
        grants,
        &crate::authority_host::PLATFORM_AUTHORITY_HOST,
    );
    let revocations_hex = lookup.revocations_digest.to_hex();
    let label = if authority.is_none() {
        "unresolved".to_owned()
    } else if lookup.revocations_digest == Digest::of(b"unreadable") {
        "unreadable".to_owned()
    } else {
        revocations_hex.clone()
    };
    let object = BTreeMap::from([
        ("adapter", crate::ADAPTER_DIGEST.to_owned()),
        ("forced_lane", forced_lane),
        ("generator", crate::GENERATOR_VERSION.to_owned()),
        ("grants", Digest::of(crate::GRANTS).to_hex()),
        ("revocations", revocations_hex),
    ]);
    let bytes = canonical::to_vec(&object)?;
    Ok((Digest::of(&bytes).to_hex(), label))
}
