//! A capability miss and the restart record encoding (D21, D51).

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use std::path::{Path, PathBuf};

/// The lossless host-local path encoding of restart records.
///
/// The store owns record ordering and integrity. The host implementation owns
/// conversion between `PathBuf` and the persistent byte representation.
pub trait PathCodec: std::fmt::Debug + Send + Sync {
    /// Encodes `path` as host-local persistent bytes.
    fn encode_path(&self, path: &Path) -> Vec<u8>;

    /// Decodes bytes produced by `encode_path` on this host.
    fn decode_path(&self, bytes: &[u8]) -> Option<PathBuf>;
}

/// One capability miss of a unit: the missed capability and the path and
/// SHA-256 digest of each source file the session read. Sources are
/// sorted by path bytes then digest and distinct. An entry matches a
/// later request only when each source still exists with that digest.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CapabilityMiss {
    unit_key: UnitKey,
    capability: Capability,
    sources: Vec<(PathBuf, Digest)>,
}

impl CapabilityMiss {
    /// The miss of `capability` for `unit_key` with `sources` read by
    /// the session. Duplicate sources collapse; the list is sorted.
    #[must_use]
    pub fn new(
        unit_key: UnitKey,
        capability: Capability,
        mut sources: Vec<(PathBuf, Digest)>,
    ) -> CapabilityMiss {
        sources.sort();
        sources.dedup();
        CapabilityMiss {
            unit_key,
            capability,
            sources,
        }
    }

    /// The launch unit key of the missed unit.
    #[must_use]
    pub fn unit_key(&self) -> UnitKey {
        self.unit_key
    }

    /// The missed capability.
    #[must_use]
    pub fn capability(&self) -> &Capability {
        &self.capability
    }

    /// The sources the session read, sorted and distinct.
    #[must_use]
    pub fn sources(&self) -> &[(PathBuf, Digest)] {
        &self.sources
    }

    /// Consumes the entry into its parts.
    #[must_use]
    pub fn into_parts(self) -> (UnitKey, Capability, Vec<(PathBuf, Digest)>) {
        (self.unit_key, self.capability, self.sources)
    }

    /// True when each recorded source still digests as recorded under
    /// `digest_of`. A missing or changed source excludes the entry.
    pub fn matches(&self, digest_of: impl Fn(&Path) -> Option<Digest>) -> bool {
        self.sources
            .iter()
            .all(|(path, digest)| digest_of(path) == Some(*digest))
    }
}

impl From<(UnitKey, Capability, Vec<(PathBuf, Digest)>)> for CapabilityMiss {
    fn from(parts: (UnitKey, Capability, Vec<(PathBuf, Digest)>)) -> CapabilityMiss {
        CapabilityMiss::new(parts.0, parts.1, parts.2)
    }
}

/// The digest of the file at `path`, or `None` when it cannot be read.
/// Callers apply the secret-path rule of Cargo compatibility rule 10
/// before asking for a path they must not open.
#[must_use]
pub fn digest_of(path: &Path) -> Option<Digest> {
    let bytes = std::fs::read(path).ok()?;
    Some(Digest::of(&bytes))
}

/// True when each `(path, digest)` source still digests as recorded.
pub fn sources_match(
    sources: &[(PathBuf, Digest)],
    digest_of: impl Fn(&Path) -> Option<Digest>,
) -> bool {
    sources
        .iter()
        .all(|(path, digest)| digest_of(path) == Some(*digest))
}

/// Sorts entries by unit key, capability and encoded source list, and drops
/// duplicates. Each source compares digest bytes before encoded path bytes;
/// shorter prefixes sort first.
pub fn sort_entries(entries: &mut Vec<CapabilityMiss>, path_codec: &dyn PathCodec) {
    entries.sort_by(|left, right| compare_entries(left, right, path_codec));
    entries.dedup();
}

pub(crate) fn compare_entries(
    left: &CapabilityMiss,
    right: &CapabilityMiss,
    path_codec: &dyn PathCodec,
) -> std::cmp::Ordering {
    left.unit_key
        .cmp(&right.unit_key)
        .then_with(|| left.capability.cmp(&right.capability))
        .then_with(|| compare_sources(&left.sources, &right.sources, path_codec))
}

fn compare_sources(
    left: &[(PathBuf, Digest)],
    right: &[(PathBuf, Digest)],
    path_codec: &dyn PathCodec,
) -> std::cmp::Ordering {
    left.iter()
        .zip(right)
        .map(|((l_path, l_digest), (r_path, r_digest))| {
            l_digest.cmp(r_digest).then_with(|| {
                path_codec
                    .encode_path(l_path)
                    .cmp(&path_codec.encode_path(r_path))
            })
        })
        .find(|ordering| *ordering != std::cmp::Ordering::Equal)
        .unwrap_or_else(|| left.len().cmp(&right.len()))
}

pub(crate) fn encode(entries: &[CapabilityMiss], path_codec: &dyn PathCodec) -> Vec<u8> {
    let mut out = Vec::new();
    push_u32(&mut out, u32::try_from(entries.len()).unwrap_or(u32::MAX));
    for entry in entries {
        out.extend_from_slice(&entry.unit_key.digest().to_hex().into_bytes());
        push_bytes(&mut out, String::from(entry.capability.clone()).as_bytes());
        push_u32(
            &mut out,
            u32::try_from(entry.sources.len()).unwrap_or(u32::MAX),
        );
        for (path, digest) in &entry.sources {
            push_bytes(&mut out, &path_codec.encode_path(path));
            out.extend_from_slice(&digest.to_hex().into_bytes());
        }
    }
    out
}

pub(crate) fn decode(payload: &[u8], path_codec: &dyn PathCodec) -> Option<Vec<CapabilityMiss>> {
    let mut reader = Reader {
        bytes: payload,
        at: 0,
    };
    let count = usize::try_from(reader.u32()?).ok()?;
    let mut entries = Vec::with_capacity(count.min(1 << 20));
    for _ in 0..count {
        entries.push(decode_entry(&mut reader, path_codec)?);
    }
    if reader.at != payload.len() {
        return None;
    }
    sort_entries(&mut entries, path_codec);
    if encode(&entries, path_codec) != payload {
        return None;
    }
    Some(entries)
}

fn decode_unit_key(reader: &mut Reader) -> Option<UnitKey> {
    let unit_hex = reader.take(64)?;
    let text = std::str::from_utf8(unit_hex).ok()?;
    Some(UnitKey::new(Digest::from_hex(text).ok()?))
}

fn decode_capability(reader: &mut Reader) -> Option<Capability> {
    reader.bytes_string()?.parse().ok()
}

fn decode_sources(
    reader: &mut Reader,
    path_codec: &dyn PathCodec,
) -> Option<Vec<(PathBuf, Digest)>> {
    let source_count = usize::try_from(reader.u32()?).ok()?;
    let mut sources = Vec::with_capacity(source_count.min(1 << 20));
    for _ in 0..source_count {
        let path = reader.path(path_codec)?;
        let digest_hex = reader.take(64)?;
        let text = std::str::from_utf8(digest_hex).ok()?;
        let digest = Digest::from_hex(text).ok()?;
        sources.push((path, digest));
    }
    Some(sources)
}

fn decode_entry(reader: &mut Reader, path_codec: &dyn PathCodec) -> Option<CapabilityMiss> {
    let unit_key = decode_unit_key(reader)?;
    let capability = decode_capability(reader)?;
    let sources = decode_sources(reader, path_codec)?;
    Some(CapabilityMiss::new(unit_key, capability, sources))
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    push_u32(out, u32::try_from(bytes.len()).unwrap_or(u32::MAX));
    out.extend_from_slice(bytes);
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, len: usize) -> Option<&[u8]> {
        let end = self.at.checked_add(len)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes = self.take(4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn bytes_string(&mut self) -> Option<String> {
        let len = usize::try_from(self.u32()?).ok()?;
        String::from_utf8(self.take(len)?.to_vec()).ok()
    }

    fn path(&mut self, path_codec: &dyn PathCodec) -> Option<PathBuf> {
        let len = usize::try_from(self.u32()?).ok()?;
        path_codec.decode_path(self.take(len)?)
    }
}

#[cfg(test)]
mod tests {
    use super::{CapabilityMiss, decode, digest_of, encode, sort_entries, sources_match};
    use crate::test_codec::TEST_PATH_CODEC;
    use receipt::digest::Digest;
    use receipt::keys::UnitKey;
    use std::path::PathBuf;

    fn miss(name: &str, source: &str) -> CapabilityMiss {
        CapabilityMiss::new(
            UnitKey::new(Digest::of(name.as_bytes())),
            name.parse().expect("capability parses"),
            vec![(PathBuf::from(source), Digest::of(source.as_bytes()))],
        )
    }

    #[test]
    fn round_trips_sorted_entries() {
        check_round_trips_sorted_entries();
    }

    fn check_round_trips_sorted_entries() {
        let mut entries = vec![miss("generate.core", "b.rs"), miss("generate.core", "a.rs")];
        sort_entries(&mut entries, &TEST_PATH_CODEC);
        assert_eq!(
            decode(&encode(&entries, &TEST_PATH_CODEC), &TEST_PATH_CODEC),
            Some(entries)
        );
    }

    #[test]
    #[cfg(unix)]
    fn nonunicode_source_paths_round_trip() {
        check_nonunicode_source_paths_round_trip();
    }

    #[cfg(unix)]
    fn check_nonunicode_source_paths_round_trip() {
        use std::os::unix::ffi::OsStringExt as _;

        let path = PathBuf::from(std::ffi::OsString::from_vec(b"src-\xff.rs".to_vec()));
        let mut entries = vec![CapabilityMiss::new(
            UnitKey::new(Digest::of(b"unit")),
            "generate.core".parse().expect("capability parses"),
            vec![(path, Digest::of(b"source"))],
        )];
        sort_entries(&mut entries, &TEST_PATH_CODEC);
        assert_eq!(
            decode(&encode(&entries, &TEST_PATH_CODEC), &TEST_PATH_CODEC),
            Some(entries)
        );
    }

    #[test]
    fn sources_are_sorted_and_distinct() {
        check_sources_are_sorted_and_distinct();
    }

    fn check_sources_are_sorted_and_distinct() {
        let source = (PathBuf::from("a.rs"), Digest::of(b"a"));
        let entry = CapabilityMiss::new(
            UnitKey::new(Digest::of(b"u")),
            "generate.core".parse().expect("capability parses"),
            vec![
                (PathBuf::from("z.rs"), Digest::of(b"z")),
                source.clone(),
                source,
            ],
        );
        assert_eq!(entry.sources().len(), 2);
        assert_eq!(entry.sources()[0].0, PathBuf::from("a.rs"));
    }

    #[test]
    fn matching_requires_each_source_digest() {
        check_matching_requires_each_source_digest();
    }

    fn check_matching_requires_each_source_digest() {
        let entry = miss("generate.core", "a.rs");
        let digest = Digest::of(b"a.rs");
        assert!(entry.matches(|path| (path == std::path::Path::new("a.rs")).then_some(digest)));
        assert!(!entry.matches(|_| None));
        assert!(sources_match(entry.sources(), |_| Some(digest)));
        assert_eq!(
            digest_of(std::path::Path::new("/nonexistent-crabinary"),),
            None
        );
    }

    #[test]
    fn sorts_same_capability_by_digest_before_path() {
        check_sorts_same_capability_by_digest_before_path();
    }

    fn check_sorts_same_capability_by_digest_before_path() {
        let zero_digest = Digest::from_hex(&"00".repeat(32)).expect("digest parses");
        let ff_digest = Digest::from_hex(&"ff".repeat(32)).expect("digest parses");
        let zero_entry = CapabilityMiss::new(
            UnitKey::new(Digest::of(b"unit")),
            "generate.core".parse().expect("capability parses"),
            vec![(PathBuf::from("z.rs"), zero_digest)],
        );
        let ff_entry = CapabilityMiss::new(
            UnitKey::new(Digest::of(b"unit")),
            "generate.core".parse().expect("capability parses"),
            vec![(PathBuf::from("a.rs"), ff_digest)],
        );
        let mut entries = vec![ff_entry, zero_entry.clone()];
        sort_entries(&mut entries, &TEST_PATH_CODEC);
        assert_eq!(entries[0], zero_entry);
        assert_eq!(entries[0].sources()[0].0, PathBuf::from("z.rs"));
    }

    #[test]
    fn sort_entries_orders_by_unit_key() {
        check_sort_entries_orders_by_unit_key();
    }

    fn check_sort_entries_orders_by_unit_key() {
        let cap: receipt::capability::Capability =
            "generate.core".parse().expect("capability parses");
        let d = Digest::of(b"src");
        let u1 = UnitKey::new(Digest::from_hex(&"00".repeat(32)).expect("digest parses"));
        let u2 = UnitKey::new(Digest::from_hex(&"ff".repeat(32)).expect("digest parses"));
        let m1 = CapabilityMiss::new(u1, cap.clone(), vec![(PathBuf::from("a.rs"), d)]);
        let m2 = CapabilityMiss::new(u2, cap, vec![(PathBuf::from("a.rs"), d)]);
        let mut entries = vec![m2.clone(), m1.clone(), m2.clone()];
        sort_entries(&mut entries, &TEST_PATH_CODEC);
        assert_eq!(entries, vec![m1, m2]);
    }
}
