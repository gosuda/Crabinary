//! Record kinds and the one record key constructor (D51, D56).

use receipt::digest::Digest;
use receipt::keys::UnitKey;

/// The kind of a store record. Instance records hold the serialized
/// instance bytes keyed by their instance digest; restart records hold
/// the sorted capability-miss entries of one unit key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecordKind {
    /// A serialized instance body and its ABI records.
    Instance,
    /// The sorted `CapabilityMiss` entries of one unit.
    Restart,
}

impl RecordKind {
    /// The stable tag byte in the record file and the directory name.
    #[must_use]
    pub fn tag(self) -> u8 {
        match self {
            RecordKind::Instance => 1,
            RecordKind::Restart => 2,
        }
    }

    /// The directory segment below the store root.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RecordKind::Instance => "instance",
            RecordKind::Restart => "restart",
        }
    }

    /// The record kind with this tag byte, if any.
    #[must_use]
    pub fn from_tag(tag: u8) -> Option<RecordKind> {
        match tag {
            1 => Some(RecordKind::Instance),
            2 => Some(RecordKind::Restart),
            _ => None,
        }
    }
}

/// A content-addressed record name: a kind and a digest. The digest of an
/// instance record is the instance key digest; the digest of a restart
/// record is a unit key digest (`RecordKey::new(RecordKind::Restart,
/// unit_key.digest())`). Key types have no conversions between each
/// other; callers pass the inner digest and the kind here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordKey {
    kind: RecordKind,
    digest: Digest,
}

impl RecordKey {
    /// The one record key constructor.
    #[must_use]
    pub fn new(kind: RecordKind, digest: Digest) -> RecordKey {
        RecordKey { kind, digest }
    }

    /// The record kind.
    #[must_use]
    pub fn kind(self) -> RecordKind {
        self.kind
    }

    /// The record digest: an instance key digest or a unit key digest.
    #[must_use]
    pub fn digest(self) -> Digest {
        self.digest
    }
}

/// The S1 unit key of D51: the SHA-256 of the canonical JSON object with
/// sorted keys `args`, `cwd`, `grants` and `pin`. Each argument and the
/// canonical absolute working directory are lowercase hex bytes. `cwd`
/// is canonicalized when it exists; otherwise the longest existing
/// ancestor is canonicalized and the normalized suffix appended.
/// Relative source paths in `args` are resolved by the caller against
/// this directory before recording their identity.
#[must_use]
pub fn s1_unit_key(
    args: &[Vec<u8>],
    cwd: &std::path::Path,
    grants: Digest,
    pin: Digest,
) -> UnitKey {
    let cwd = canonical_path(cwd);
    let mut json = String::from("{\"args\":[");
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push('"');
        json.push_str(&hex(arg));
        json.push('"');
    }
    json.push_str("],\"cwd\":\"");
    json.push_str(&hex(&cwd));
    json.push_str("\",\"grants\":\"");
    json.push_str(&grants.to_hex());
    json.push_str("\",\"pin\":\"");
    json.push_str(&pin.to_hex());
    json.push_str("\"}");
    UnitKey::new(Digest::of(json.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn canonical_path(path: &std::path::Path) -> Vec<u8> {
    let mut ancestor = path;
    loop {
        if let Ok(canonical) = ancestor.canonicalize() {
            return with_suffix(&canonical, path, ancestor);
        }
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => return path.as_os_str().as_encoded_bytes().to_vec(),
        }
    }
}

fn with_suffix(
    canonical: &std::path::Path,
    path: &std::path::Path,
    ancestor: &std::path::Path,
) -> Vec<u8> {
    let suffix = path
        .strip_prefix(ancestor)
        .unwrap_or(path)
        .as_os_str()
        .as_encoded_bytes();
    join_suffix(canonical.as_os_str().as_encoded_bytes(), suffix)
}

fn join_suffix(canonical: &[u8], suffix: &[u8]) -> Vec<u8> {
    let mut out = canonical.to_vec();
    let mut separator = [0; 4];
    let separator = std::path::MAIN_SEPARATOR
        .encode_utf8(&mut separator)
        .as_bytes();
    if !out.ends_with(separator) && !suffix.is_empty() {
        out.extend_from_slice(separator);
    }
    out.extend_from_slice(suffix);
    out
}

#[cfg(test)]
mod tests {
    use super::{RecordKey, RecordKind, s1_unit_key};
    use receipt::digest::Digest;

    #[test]
    fn key_keeps_kind_and_digest() {
        check_key_keeps_kind_and_digest();
    }

    fn check_key_keeps_kind_and_digest() {
        let digest = Digest::of(b"record");
        let instance = RecordKey::new(RecordKind::Instance, digest);
        let restart = RecordKey::new(RecordKind::Restart, digest);
        assert_eq!(instance.kind(), RecordKind::Instance);
        assert_eq!(restart.kind(), RecordKind::Restart);
        assert_eq!(instance.digest(), digest);
        assert_ne!(instance, restart);
        assert_eq!(RecordKind::from_tag(1), Some(RecordKind::Instance));
        assert_eq!(RecordKind::from_tag(2), Some(RecordKind::Restart));
        assert_eq!(RecordKind::from_tag(9), None);
    }

    #[test]
    fn s1_unit_key_depends_on_every_field() {
        check_s1_unit_key_depends_on_every_field();
    }

    fn check_s1_unit_key_depends_on_every_field() {
        let grants = Digest::of(b"grants");
        let pin = Digest::of(b"pin");
        let base = s1_unit_key(
            &[b"--crate-name".to_vec()],
            std::path::Path::new("/nonexistent-cwd"),
            grants,
            pin,
        );
        let other_args = s1_unit_key(
            &[b"--crate-name".to_vec(), b"x".to_vec()],
            std::path::Path::new("/nonexistent-cwd"),
            grants,
            pin,
        );
        let other_cwd = s1_unit_key(
            &[b"--crate-name".to_vec()],
            std::path::Path::new("/other-cwd"),
            grants,
            pin,
        );
        let other_grants = s1_unit_key(
            &[b"--crate-name".to_vec()],
            std::path::Path::new("/nonexistent-cwd"),
            Digest::of(b"other"),
            pin,
        );
        let other_pin = s1_unit_key(
            &[b"--crate-name".to_vec()],
            std::path::Path::new("/nonexistent-cwd"),
            grants,
            Digest::of(b"other"),
        );
        assert_ne!(base, other_args);
        assert_ne!(base, other_cwd);
        assert_ne!(base, other_grants);
        assert_ne!(base, other_pin);
        assert_eq!(
            base,
            s1_unit_key(
                &[b"--crate-name".to_vec()],
                std::path::Path::new("/nonexistent-cwd"),
                grants,
                pin
            )
        );
    }
}
