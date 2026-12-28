//! `HMAC-SHA256` receipt and output-index tag persistence and active-context classification.

use std::io;

use platform::fs::ContainedDirectory;
use receipt::digest::Digest;
use receipt::mac::{KEY_LEN, record_mac, verify_record_mac};

use super::derive_receipt_key_id;

/// Verification classification for an authenticated receipt or output-index record.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AuthRecordStatus {
    /// Authenticated under the active receipt key.
    Verified(Vec<u8>),
    /// Tagged with a different well-formed receipt key ID and digest (another store or `--no-store` run).
    ForeignContext,
    /// Missing, malformed, or failed MAC verification under the active receipt key.
    Invalid,
}

/// Writes `<record_id>.mac` (`<key_id>:<tag_hex>`) atomically inside `tag_dir`.
pub(crate) fn write_record_tag(
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    payload: &[u8],
    key: &[u8; KEY_LEN],
) -> io::Result<()> {
    let key_id = derive_receipt_key_id(key);
    let tag = record_mac(key, domain, record_id, payload).to_hex();
    let mac_name = format!("{record_id}.mac");
    let formatted = format!("{key_id}:{tag}");
    let _ = tag_dir.write_atomic_file(&mac_name, formatted.as_bytes())?;
    Ok(())
}

/// Reads `record_id` from `data_dir` and classifies `<record_id>.mac` in `tag_dir` against `key`.
pub(crate) fn read_authenticated_record_status(
    data_dir: &ContainedDirectory,
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    key: &[u8; KEY_LEN],
) -> AuthRecordStatus {
    let (Ok(payload), Ok(mac_bytes)) = (
        data_dir.read_private_file(record_id),
        tag_dir.read_private_file(&format!("{record_id}.mac")),
    ) else {
        return AuthRecordStatus::Invalid;
    };
    let Ok(raw_str) = std::str::from_utf8(&mac_bytes) else {
        return AuthRecordStatus::Invalid;
    };
    classify_mac_tag(raw_str.trim(), key, domain, record_id, payload)
}

fn classify_mac_tag(
    trimmed: &str,
    key: &[u8; KEY_LEN],
    domain: &str,
    record_id: &str,
    payload: Vec<u8>,
) -> AuthRecordStatus {
    let active_id = derive_receipt_key_id(key);
    let (recorded_id, tag_hex) = match trimmed.split_once(':') {
        Some((id, rest)) => (Some(id), rest),
        None => (None, trimmed),
    };
    let Ok(expected) = Digest::from_hex(tag_hex) else {
        return AuthRecordStatus::Invalid;
    };
    if let Some(id) = recorded_id {
        if Digest::from_hex(id).is_err() {
            return AuthRecordStatus::Invalid;
        }
        if id != active_id {
            return AuthRecordStatus::ForeignContext;
        }
    }
    if verify_record_mac(key, domain, record_id, &payload, expected) {
        AuthRecordStatus::Verified(payload)
    } else {
        AuthRecordStatus::Invalid
    }
}

#[cfg(test)]
mod tests {
    use receipt::mac::record_mac;

    use super::{AuthRecordStatus, classify_mac_tag, derive_receipt_key_id};

    fn check_classify_mac_tag_rejects_malformed_foreign_and_tampered_active_tags() {
        let key_a = [0x31_u8; 32];
        let key_b = [0x42_u8; 32];
        let domain = "crabinary.output-index.v1";
        let record_id = "20-99";
        let payload = b"{\"digest\":\"ok\"}";
        let id_a = derive_receipt_key_id(&key_a);
        let id_b = derive_receipt_key_id(&key_b);
        let tag_a = record_mac(&key_a, domain, record_id, payload).to_hex();
        let tag_b = record_mac(&key_b, domain, record_id, payload).to_hex();

        assert_eq!(
            classify_mac_tag(
                &format!("{id_a}:{tag_a}"),
                &key_a,
                domain,
                record_id,
                payload.to_vec()
            ),
            AuthRecordStatus::Verified(payload.to_vec())
        );
        assert_eq!(
            classify_mac_tag(
                &format!("{id_b}:{tag_b}"),
                &key_a,
                domain,
                record_id,
                payload.to_vec()
            ),
            AuthRecordStatus::ForeignContext
        );
        assert_eq!(
            classify_mac_tag(
                &format!("{id_b}:not-a-valid-64-hex-digest"),
                &key_a,
                domain,
                record_id,
                payload.to_vec()
            ),
            AuthRecordStatus::Invalid
        );
        assert_eq!(
            classify_mac_tag(
                &format!("{id_a}:{tag_b}"),
                &key_a,
                domain,
                record_id,
                payload.to_vec()
            ),
            AuthRecordStatus::Invalid
        );
    }

    #[test]
    fn classify_mac_tag_rejects_malformed_foreign_and_tampered_active_tags() {
        check_classify_mac_tag_rejects_malformed_foreign_and_tampered_active_tags();
    }
}
