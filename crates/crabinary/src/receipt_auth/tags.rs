//! Context-partitioned `HMAC-SHA256` receipt and output-index tag management.

use std::io;

use platform::fs::ContainedDirectory;
use receipt::digest::Digest;
use receipt::mac::{KEY_LEN, record_mac, verify_record_mac};

const AUTH_CONTEXT_DOMAIN: &str = "crabinary.auth-context.v1";

/// Outcome of verifying a receipt or output-index record under the active authentication key.
pub(crate) enum RecordAuth {
    /// Authenticated under the active key (`<auth_id>-<record_id>.mac` or legacy `<record_id>.mac`).
    Authenticated(Vec<u8>),
    /// Carries only well-formed tag file(s) from another authentication context (`<other_id>-<record_id>.mac`).
    ForeignContext,
    /// Missing record, missing tag, malformed tag, or failed MAC verification under the active context.
    InvalidOrMissing,
}

/// Derives a deterministic, non-secret 64-hex context identifier from `key`.
#[must_use]
pub(crate) fn auth_context_id(key: &[u8; KEY_LEN]) -> String {
    record_mac(key, AUTH_CONTEXT_DOMAIN, "context", &[]).to_hex()
}

/// Writes `<auth_id>-<record_id>.mac` (64 lowercase hex characters) atomically inside `tag_dir`.
pub(crate) fn write_record_tag(
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    payload: &[u8],
    key: &[u8; KEY_LEN],
) -> io::Result<()> {
    let tag = record_mac(key, domain, record_id, payload);
    let ctx_id = auth_context_id(key);
    let mac_name = format!("{ctx_id}-{record_id}.mac");
    let _ = tag_dir.write_atomic_file(&mac_name, tag.to_hex().as_bytes())?;
    Ok(())
}

/// Reads `record_id` from `data_dir` and verifies its tag in `tag_dir` under `key`,
/// distinguishing active authentication, foreign-context tags, and missing/tampered tags.
pub(crate) fn verify_record_in_context(
    data_dir: &ContainedDirectory,
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    key: &[u8; KEY_LEN],
) -> RecordAuth {
    let Ok(payload) = data_dir.read_private_file(record_id) else {
        return RecordAuth::InvalidOrMissing;
    };
    let ctx_id = auth_context_id(key);
    let active_tag = format!("{ctx_id}-{record_id}.mac");
    if let Ok(mac_bytes) = tag_dir.read_private_file(&active_tag) {
        return verify_tag_bytes(key, domain, record_id, payload, &mac_bytes);
    }
    let legacy_tag = format!("{record_id}.mac");
    if let Ok(mac_bytes) = tag_dir.read_private_file(&legacy_tag) {
        return verify_tag_bytes(key, domain, record_id, payload, &mac_bytes);
    }
    if has_only_valid_foreign_tags(tag_dir, record_id) {
        RecordAuth::ForeignContext
    } else {
        RecordAuth::InvalidOrMissing
    }
}

/// Reads `record_id` from `data_dir` and returns its bytes only when authenticated under `key`.
pub(crate) fn read_authenticated_record(
    data_dir: &ContainedDirectory,
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    key: &[u8; KEY_LEN],
) -> Option<Vec<u8>> {
    match verify_record_in_context(data_dir, tag_dir, record_id, domain, key) {
        RecordAuth::Authenticated(bytes) => Some(bytes),
        RecordAuth::ForeignContext | RecordAuth::InvalidOrMissing => None,
    }
}

fn verify_tag_bytes(
    key: &[u8; KEY_LEN],
    domain: &str,
    record_id: &str,
    payload: Vec<u8>,
    mac_bytes: &[u8],
) -> RecordAuth {
    let Some(expected) = parse_digest_bytes(mac_bytes) else {
        return RecordAuth::InvalidOrMissing;
    };
    if verify_record_mac(key, domain, record_id, &payload, expected) {
        RecordAuth::Authenticated(payload)
    } else {
        RecordAuth::InvalidOrMissing
    }
}

fn has_only_valid_foreign_tags(tag_dir: &ContainedDirectory, record_id: &str) -> bool {
    let Ok(names) = tag_dir.child_file_names() else {
        return false;
    };
    let suffix = format!("-{record_id}.mac");
    let mut found_foreign = false;
    for name in names {
        let Some(prefix) = name.strip_suffix(&suffix) else {
            continue;
        };
        if !is_lowercase_hex_64(prefix) || !tag_file_has_valid_digest(tag_dir, &name) {
            return false;
        }
        found_foreign = true;
    }
    found_foreign
}

fn tag_file_has_valid_digest(tag_dir: &ContainedDirectory, name: &str) -> bool {
    tag_dir
        .read_private_file(name)
        .ok()
        .and_then(|bytes| parse_digest_bytes(&bytes))
        .is_some()
}

fn parse_digest_bytes(bytes: &[u8]) -> Option<Digest> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    Digest::from_hex(text).ok()
}

fn is_lowercase_hex_64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
