//! RFC 2104 `HMAC-SHA256` message authentication built on [`Digest`] (D43).

use crate::digest::Digest;

/// Byte length of a caller-private receipt authentication key (256 bits).
pub const KEY_LEN: usize = 32;

const BLOCK_LEN: usize = 64;

/// Computes the RFC 2104 `HMAC-SHA256` tag of `message` under `key`.
#[must_use]
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> Digest {
    let key_block = normalize_key_block(key);
    let mut inner_input = Vec::with_capacity(BLOCK_LEN + message.len());
    for &byte in &key_block {
        inner_input.push(byte ^ 0x36);
    }
    inner_input.extend_from_slice(message);
    let inner = Digest::of(&inner_input);
    let mut outer_input = [0_u8; BLOCK_LEN + 32];
    for (dst, &byte) in outer_input[..BLOCK_LEN].iter_mut().zip(&key_block) {
        *dst = byte ^ 0x5c;
    }
    outer_input[BLOCK_LEN..].copy_from_slice(inner.as_bytes());
    Digest::of(&outer_input)
}

/// Verifies `expected` against `hmac_sha256(key, message)` in constant time.
#[must_use]
pub fn verify_hmac_sha256(key: &[u8], message: &[u8], expected: Digest) -> bool {
    let actual = hmac_sha256(key, message);
    constant_time_eq(actual.as_bytes(), expected.as_bytes())
}

/// Computes a domain- and identifier-bound `HMAC-SHA256` tag over `payload`.
#[must_use]
pub fn record_mac(key: &[u8; KEY_LEN], domain: &str, record_id: &str, payload: &[u8]) -> Digest {
    let framed = frame_record(domain, record_id, payload);
    hmac_sha256(key, &framed)
}

/// Verifies a domain- and identifier-bound `HMAC-SHA256` tag over `payload` in constant time.
#[must_use]
pub fn verify_record_mac(
    key: &[u8; KEY_LEN],
    domain: &str,
    record_id: &str,
    payload: &[u8],
    expected: Digest,
) -> bool {
    let actual = record_mac(key, domain, record_id, payload);
    constant_time_eq(actual.as_bytes(), expected.as_bytes())
}

fn normalize_key_block(key: &[u8]) -> [u8; BLOCK_LEN] {
    let mut block = [0_u8; BLOCK_LEN];
    if key.len() > BLOCK_LEN {
        let hashed = Digest::of(key);
        block[..32].copy_from_slice(hashed.as_bytes());
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    block
}

fn frame_record(domain: &str, record_id: &str, payload: &[u8]) -> Vec<u8> {
    let domain_bytes = domain.as_bytes();
    let id_bytes = record_id.as_bytes();
    let mut buf = Vec::with_capacity(16 + domain_bytes.len() + id_bytes.len() + payload.len());
    let domain_len = u64::try_from(domain_bytes.len()).unwrap_or(u64::MAX);
    let id_len = u64::try_from(id_bytes.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&domain_len.to_le_bytes());
    buf.extend_from_slice(domain_bytes);
    buf.extend_from_slice(&id_len.to_le_bytes());
    buf.extend_from_slice(id_bytes);
    buf.extend_from_slice(payload);
    buf
}

fn constant_time_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut diff = 0_u8;
    for (&lhs, &rhs) in left.iter().zip(right) {
        diff |= lhs ^ rhs;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::{KEY_LEN, hmac_sha256, record_mac, verify_hmac_sha256, verify_record_mac};
    use crate::digest::Digest;

    fn check_rfc_4231_sha256_vectors() {
        let tag1 = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            tag1.to_hex(),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert!(verify_hmac_sha256(&[0x0b; 20], b"Hi There", tag1));

        let tag2 = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            tag2.to_hex(),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        let tag3 = hmac_sha256(&[0xaa; 20], &[0xdd; 50]);
        assert_eq!(
            tag3.to_hex(),
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
        );

        let tag6 = hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            tag6.to_hex(),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn matches_rfc_4231_sha256_vectors() {
        check_rfc_4231_sha256_vectors();
    }

    fn check_record_mac_binds_domain_id_and_payload() {
        let key = [0x42_u8; KEY_LEN];
        let tag = record_mac(&key, "unit", "abc.json", b"{\"ok\":true}");
        assert!(verify_record_mac(
            &key,
            "unit",
            "abc.json",
            b"{\"ok\":true}",
            tag
        ));
        assert!(!verify_record_mac(
            &[0x43_u8; KEY_LEN],
            "unit",
            "abc.json",
            b"{\"ok\":true}",
            tag
        ));
        assert!(!verify_record_mac(
            &key,
            "output",
            "abc.json",
            b"{\"ok\":true}",
            tag
        ));
        assert!(!verify_record_mac(
            &key,
            "unit",
            "def.json",
            b"{\"ok\":true}",
            tag
        ));
        assert!(!verify_record_mac(
            &key,
            "unit",
            "abc.json",
            b"{\"ok\":false}",
            tag
        ));
        assert!(!verify_record_mac(
            &key,
            "unit",
            "abc.json",
            b"{\"ok\":true}",
            Digest::of(b"forged")
        ));
    }

    #[test]
    fn record_mac_binds_domain_id_and_payload() {
        check_record_mac_binds_domain_id_and_payload();
    }
}
