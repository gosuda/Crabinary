//! Deterministic sorted symbol-name projection over validated native ELF objects.

use super::{Result, invalid, io};
use crate::adapter::{ArtifactKind, I10Summary, SnapshotHash, WorkspaceTrust};
#[cfg(test)]
use crate::cache::ReadOutcome;
use crate::cache::StoredArtifactEntry;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

/// Query kind identifying the optional symbol-name projection for storage policy decisions.
pub(super) const QUERY_KIND: &str = "optional_symbol_names";

/// Binary encoding version of a symbol-name projection.
pub(super) const FORMAT_VERSION: u32 = 1;

const KEY_MAGIC: [u8; 4] = *b"CBKY";
const PROJECTION_MAGIC: [u8; 4] = *b"CBSY";
const CHECKSUM_LEN: usize = 32;
const PROJECTION_HEADER_LEN: usize = 4 + 4 + 32 + 4;

const ELF_HEADER_SIZE: u16 = 64;
const SECTION_HEADER_SIZE: usize = 64;
const SYMBOL_ENTRY_SIZE: usize = 24;

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EV_CURRENT: u8 = 1;
const ET_REL: u16 = 1;
const EM_X86_64: u16 = 62;

const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;

const SHN_UNDEF: u16 = 0;
const SHN_LORESERVE: u16 = 0xff00;
const SHN_ABS: u16 = 0xfff1;
const SHN_COMMON: u16 = 0xfff2;
const SHN_XINDEX: u16 = 0xffff;

const STB_LOCAL: u8 = 0;
const STB_GLOBAL: u8 = 1;
const STB_WEAK: u8 = 2;

const STT_NOTYPE: u8 = 0;
const STT_OBJECT: u8 = 1;
const STT_FUNC: u8 = 2;
const STT_SECTION: u8 = 3;
const STT_FILE: u8 = 4;
const STT_COMMON: u8 = 5;
const STT_TLS: u8 = 6;

const ARCHIVE_OBJECT_PREFIX: &str = "crabinary-rlib-";

pub(super) fn library_objects(files: &mut Vec<(ArtifactKind, PathBuf)>) -> Result<()> {
    if files.iter().any(|(kind, _)| *kind == ArtifactKind::Object) {
        return Ok(());
    }
    let Some((_, library)) = files.iter().find(|(kind, _)| *kind == ArtifactKind::Rlib) else {
        return Ok(());
    };
    let archive = fs::read(library).map_err(io)?;
    let objects = archive_objects(&archive)?;
    let dir = library
        .parent()
        .ok_or_else(|| invalid("missing archive directory"))?
        .to_owned();
    for (index, bytes) in objects.into_iter().enumerate() {
        let path = dir.join(format!("{ARCHIVE_OBJECT_PREFIX}{index}.o"));
        let mut file = File::create_new(&path).map_err(io)?;
        file.write_all(bytes).map_err(io)?;
        files.push((ArtifactKind::Object, path));
    }
    Ok(())
}

pub(super) fn archive_object(entry: &StoredArtifactEntry) -> bool {
    entry.kind == ArtifactKind::Object
        && entry
            .logical_path
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix(ARCHIVE_OBJECT_PREFIX))
            .and_then(|name| name.strip_suffix(".o"))
            .is_some_and(|index| index.parse::<usize>().is_ok())
}

fn archive_decimal(field: &[u8]) -> Result<usize> {
    let digits = field.trim_ascii_end();
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(invalid("invalid archive decimal field"));
    }
    std::str::from_utf8(digits)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("invalid archive size or name offset"))
}

fn archive_name<'a>(field: &'a [u8], table: &'a [u8]) -> Result<&'a [u8]> {
    let Some(offset) = field.strip_prefix(b"/") else {
        return field
            .strip_suffix(b"/")
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid("invalid archive member name"));
    };
    let start = archive_decimal(offset)?;
    let (prefix, tail) = table
        .split_at_checked(start)
        .ok_or_else(|| invalid("invalid archive name offset"))?;
    if !prefix.is_empty() && !prefix.ends_with(b"/\n") {
        return Err(invalid("archive name offset is not an entry boundary"));
    }
    let end = tail
        .iter()
        .position(|&byte| byte == b'\n')
        .ok_or_else(|| invalid("unterminated archive name"))?;
    tail[..end]
        .strip_suffix(b"/")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| invalid("invalid long archive name"))
}

fn archive_member<'a>(remaining: &mut &'a [u8]) -> Result<(&'a [u8], &'a [u8])> {
    let (header, body) = remaining
        .split_at_checked(60)
        .ok_or_else(|| invalid("truncated archive header"))?;
    if &header[58..] != b"`\n" {
        return Err(invalid("invalid archive header"));
    }
    let size = archive_decimal(&header[48..58])?;
    let (member, rest) = body
        .split_at_checked(size)
        .ok_or_else(|| invalid("truncated archive member"))?;
    *remaining = if size.is_multiple_of(2) {
        rest
    } else {
        rest.strip_prefix(b"\n")
            .ok_or_else(|| invalid("invalid archive alignment"))?
    };
    Ok((header[..16].trim_ascii_end(), member))
}

fn archive_objects(archive: &[u8]) -> Result<Vec<&[u8]>> {
    let mut remaining = archive
        .strip_prefix(b"!<arch>\n")
        .ok_or_else(|| invalid("unsupported library archive"))?;
    let mut objects = Vec::new();
    let mut table = None;
    while !remaining.is_empty() {
        let (field, member) = archive_member(&mut remaining)?;
        if matches!(field, b"/" | b"/SYM64/") {
            continue;
        }
        match field {
            b"//" if table.is_none() => table = Some(member),
            b"//" => return Err(invalid("duplicate archive name table")),
            _ if archive_name(field, table.unwrap_or_default())?.ends_with(b".o") => {
                objects.push(member);
            }
            _ => {}
        }
    }
    Ok(objects)
}

/// Exact identity of one validated native object in link order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ObjectIdentity {
    /// Logical path recorded for the object artifact.
    pub logical_path: String,
    /// Verified `blake3` digest of the object bytes.
    pub blob_digest: SnapshotHash,
    /// Verified byte length of the object file.
    pub byte_len: u64,
}

impl ObjectIdentity {
    /// Creates the identity of a validated object from its logical path and exact bytes.
    ///
    /// # Errors
    /// Rejects objects too large to represent.
    pub(super) fn new(logical_path: impl Into<String>, bytes: &[u8]) -> Result<Self> {
        Ok(Self {
            logical_path: logical_path.into(),
            blob_digest: SnapshotHash::hash_bytes(bytes),
            byte_len: u64::try_from(bytes.len()).map_err(|_| invalid("ELF object too large"))?,
        })
    }

    /// Extracts the identity of a mandatory stored native object artifact.
    #[must_use]
    pub(super) fn from_stored(entry: &StoredArtifactEntry) -> Option<Self> {
        let native =
            entry.kind == ArtifactKind::Object && entry.mandatory && !entry.optional_omitted;
        native.then(|| Self {
            logical_path: entry.logical_path.clone(),
            blob_digest: entry.blob_digest,
            byte_len: entry.byte_len,
        })
    }
}

/// Extracts ordered mandatory native object identities from validated manifest artifacts.
#[must_use]
pub(super) fn object_identities(artifacts: &[StoredArtifactEntry]) -> Vec<ObjectIdentity> {
    artifacts
        .iter()
        .filter_map(ObjectIdentity::from_stored)
        .collect()
}

/// Trust scope bound into a projection key so trust contexts never mix.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum TrustScope {
    /// Workspace without any active execution grant.
    Untrusted,
    /// Workspace root and capabilities of an active trust grant.
    Trusted {
        /// Canonical workspace root covered by the grant.
        workspace_root: PathBuf,
        /// Capability bitmask of the grant.
        capabilities: u8,
    },
}

impl TrustScope {
    /// Captures the trust scope of a request.
    #[must_use]
    pub(super) fn from_trust(trust: &WorkspaceTrust) -> Self {
        match trust {
            WorkspaceTrust::Untrusted => Self::Untrusted,
            WorkspaceTrust::Trusted(grant) => Self::Trusted {
                workspace_root: grant.workspace_root.clone(),
                capabilities: grant.capabilities(),
            },
        }
    }
}

/// Compiler-supplied symbol ownership and linkage evidence keyed with a projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct SymbolOwnership {
    /// Fingerprint of ownership for duplicate definitions (`I10Summary::ownership_hash`).
    pub ownership_hash: SnapshotHash,
    /// Fingerprint of symbol linkage attributes (`I10Summary::linkage_hash`).
    pub linkage_hash: SnapshotHash,
}

impl SymbolOwnership {
    /// Captures the ownership and linkage fingerprints of an object-level `I10` summary.
    #[must_use]
    pub(super) fn from_i10(summary: &I10Summary) -> Self {
        Self {
            ownership_hash: summary.ownership_hash,
            linkage_hash: summary.linkage_hash,
        }
    }
}

/// Identity of one optional symbol-name projection value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectionKey {
    /// Projection encoding version.
    pub format: u32,
    /// Tool identity that produced the native objects.
    pub tool: String,
    /// Trust scope of the requesting workspace.
    pub trust: TrustScope,
    /// Symbol ownership and linkage evidence for the object set.
    pub ownership: SymbolOwnership,
    /// Exact object identities in link order.
    pub objects: Vec<ObjectIdentity>,
}

impl ProjectionKey {
    /// Builds a projection key from the tool, trust scope, ownership evidence and object identities.
    #[must_use]
    pub(super) fn new(
        tool: &str,
        trust: &WorkspaceTrust,
        ownership: SymbolOwnership,
        objects: Vec<ObjectIdentity>,
    ) -> Self {
        Self {
            format: FORMAT_VERSION,
            tool: tool.to_owned(),
            trust: TrustScope::from_trust(trust),
            ownership,
            objects,
        }
    }

    /// Computes the canonical digest binding object identities, ownership, tool, format and trust.
    #[must_use]
    pub(super) fn digest(&self) -> SnapshotHash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&KEY_MAGIC);
        hasher.update(&self.format.to_le_bytes());
        hash_material(&mut hasher, QUERY_KIND.as_bytes());
        hash_material(&mut hasher, self.tool.as_bytes());
        hash_trust(&mut hasher, &self.trust);
        hasher.update(self.ownership.ownership_hash.as_bytes());
        hasher.update(self.ownership.linkage_hash.as_bytes());
        hash_usize(&mut hasher, self.objects.len());
        for object in &self.objects {
            hash_object(&mut hasher, object);
        }
        SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
    }
}

/// How a demanded projection value was obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectionOrigin {
    /// Verified stored bytes matched the demanded key.
    Stored,
    /// No usable stored value existed and verified objects were parsed.
    Recomputed,
    /// Stored bytes failed integrity or key verification and objects were parsed again.
    RecomputedRejected,
}

/// Deterministic sorted symbol-name projection produced from validated native objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SymbolProjection {
    key: SnapshotHash,
    names: Vec<String>,
    encoded: Vec<u8>,
}

impl SymbolProjection {
    /// Recomputes the projection from validated object bytes matching the key identities.
    ///
    /// # Errors
    /// Rejects key/object mismatches, unsupported or malformed ELF objects and oversized encodings.
    pub(super) fn recompute(key: &ProjectionKey, objects: &[&[u8]]) -> Result<Self> {
        validate_key(key)?;
        let names = project_names(key, objects)?;
        let key_digest = key.digest();
        let encoded = encode_projection(key.format, key_digest, &names)?;
        Ok(Self {
            key: key_digest,
            names,
            encoded,
        })
    }

    /// Verifies stored projection bytes against the demanded key and returns the decoded value.
    ///
    /// # Errors
    /// Rejects truncated, corrupt, mis-keyed or non-canonical stored projections.
    pub(super) fn consume(bytes: Vec<u8>, key: &ProjectionKey) -> Result<Self> {
        validate_key(key)?;
        let key_digest = key.digest();
        let names = decode_projection(&bytes, key.format, key_digest)?;
        Ok(Self {
            key: key_digest,
            names,
            encoded: bytes,
        })
    }

    /// Resolves a leased optional read, recomputing from verified objects when absent or invalid.
    ///
    /// # Errors
    /// Rejects invalid keys, object identity mismatches and unsupported or malformed objects.
    #[cfg(test)]
    pub(super) fn resolve(
        read: ReadOutcome<Vec<u8>>,
        key: &ProjectionKey,
        objects: &[&[u8]],
    ) -> Result<(Self, ProjectionOrigin)> {
        validate_key(key)?;
        match read {
            ReadOutcome::Stored(bytes) => match Self::consume(bytes, key) {
                Ok(projection) => Ok((projection, ProjectionOrigin::Stored)),
                Err(_) => Ok((
                    Self::recompute(key, objects)?,
                    ProjectionOrigin::RecomputedRejected,
                )),
            },
            ReadOutcome::IntentionallyOmitted | ReadOutcome::Incomplete => {
                Ok((Self::recompute(key, objects)?, ProjectionOrigin::Recomputed))
            }
            ReadOutcome::Rejected(_) => Ok((
                Self::recompute(key, objects)?,
                ProjectionOrigin::RecomputedRejected,
            )),
        }
    }

    pub(super) fn take_names(&mut self) -> Vec<String> {
        std::mem::take(&mut self.names)
    }

    /// Returns the sorted unique projected symbol names.
    #[must_use]
    #[cfg(test)]
    pub(super) fn names(&self) -> &[String] {
        &self.names
    }

    /// Returns the digest of the projection key this value answers.
    #[must_use]
    pub(super) fn key_digest(&self) -> SnapshotHash {
        self.key
    }

    /// Returns the canonical encoded bytes suitable for optional publication.
    #[must_use]
    pub(super) fn as_bytes(&self) -> &[u8] {
        &self.encoded
    }

    /// Returns the `blake3` blob digest of the encoded projection bytes.
    #[must_use]
    #[cfg(test)]
    pub(super) fn digest(&self) -> SnapshotHash {
        SnapshotHash::hash_bytes(&self.encoded)
    }
}

fn validate_key(key: &ProjectionKey) -> Result<()> {
    if key.format != FORMAT_VERSION {
        return Err(invalid("unsupported symbol projection format"));
    }
    if key.tool.is_empty() {
        return Err(invalid("symbol projection tool identity is empty"));
    }
    if key.objects.is_empty() {
        return Err(invalid("symbol projection has no validated objects"));
    }
    Ok(())
}

fn project_names(key: &ProjectionKey, objects: &[&[u8]]) -> Result<Vec<String>> {
    if objects.len() != key.objects.len() {
        return Err(invalid("symbol projection object count mismatch"));
    }
    let mut unique = BTreeSet::new();
    for (identity, bytes) in key.objects.iter().zip(objects) {
        let byte_len = u64::try_from(bytes.len()).map_err(|_| invalid("ELF object too large"))?;
        if byte_len != identity.byte_len || SnapshotHash::hash_bytes(bytes) != identity.blob_digest
        {
            return Err(invalid("symbol projection object identity mismatch"));
        }
        unique.extend(parse_object(bytes)?);
    }
    Ok(unique.into_iter().collect())
}

#[derive(Clone, Copy)]
struct SectionHeader {
    kind: u32,
    offset: u64,
    size: u64,
    link: u32,
    entsize: u64,
}

struct ElfTable {
    section_offset: usize,
    section_count: usize,
}

fn parse_object(bytes: &[u8]) -> Result<Vec<String>> {
    let table = parse_elf_table(bytes)?;
    let (symtab, strtab) = symbol_sections(bytes, &table)?;
    let entries = section_slice(bytes, &symtab)?;
    let strings = section_slice(bytes, &strtab)?;
    parse_symbol_table(entries, strings)
}

fn check_elf_identification(bytes: &[u8]) -> Result<()> {
    if bytes.len() < usize::from(ELF_HEADER_SIZE) {
        return Err(invalid("truncated ELF header"));
    }
    if bytes.get(..4) != Some(&ELF_MAGIC[..])
        || bytes[4] != ELFCLASS64
        || bytes[5] != ELFDATA2LSB
        || bytes[6] != EV_CURRENT
    {
        return Err(invalid("unsupported ELF identification"));
    }
    Ok(())
}

fn check_elf_object_header(bytes: &[u8]) -> Result<()> {
    if read_u16(bytes, 16)? != ET_REL
        || read_u16(bytes, 18)? != EM_X86_64
        || read_u32(bytes, 20)? != 1
        || read_u16(bytes, 52)? != ELF_HEADER_SIZE
    {
        return Err(invalid("unsupported ELF object header"));
    }
    Ok(())
}

fn parse_elf_table(bytes: &[u8]) -> Result<ElfTable> {
    check_elf_identification(bytes)?;
    check_elf_object_header(bytes)?;
    let section_offset = read_u64(bytes, 40)?;
    let section_size = read_u16(bytes, 58)?;
    let section_count = read_u16(bytes, 60)?;
    let section_names = read_u16(bytes, 62)?;
    if section_offset == 0 || section_count == 0 || usize::from(section_size) != SECTION_HEADER_SIZE
    {
        return Err(invalid("unsupported ELF section table"));
    }
    if section_names == SHN_XINDEX || (section_names != SHN_UNDEF && section_names >= section_count)
    {
        return Err(invalid("unsupported ELF section name table index"));
    }
    let section_offset =
        usize::try_from(section_offset).map_err(|_| invalid("ELF section offset overflow"))?;
    let table_len = usize::from(section_count) * SECTION_HEADER_SIZE;
    let table_end = section_offset
        .checked_add(table_len)
        .ok_or_else(|| invalid("ELF section table overflow"))?;
    if table_end > bytes.len() {
        return Err(invalid("ELF section table out of bounds"));
    }
    Ok(ElfTable {
        section_offset,
        section_count: usize::from(section_count),
    })
}

fn section_header(bytes: &[u8], table: &ElfTable, index: usize) -> Result<SectionHeader> {
    let base = table.section_offset + index * SECTION_HEADER_SIZE;
    Ok(SectionHeader {
        kind: read_u32(bytes, base + 4)?,
        offset: read_u64(bytes, base + 24)?,
        size: read_u64(bytes, base + 32)?,
        link: read_u32(bytes, base + 40)?,
        entsize: read_u64(bytes, base + 56)?,
    })
}

fn section_slice<'a>(bytes: &'a [u8], header: &SectionHeader) -> Result<&'a [u8]> {
    let start =
        usize::try_from(header.offset).map_err(|_| invalid("ELF section offset overflow"))?;
    let len = usize::try_from(header.size).map_err(|_| invalid("ELF section size overflow"))?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| invalid("ELF section bounds overflow"))?;
    bytes
        .get(start..end)
        .ok_or_else(|| invalid("ELF section out of bounds"))
}

fn find_symbol_table(bytes: &[u8], table: &ElfTable) -> Result<SectionHeader> {
    let mut symtab = None;
    for index in 0..table.section_count {
        let section = section_header(bytes, table, index)?;
        if section.kind == SHT_SYMTAB && symtab.replace(section).is_some() {
            return Err(invalid("ELF object has multiple symbol tables"));
        }
    }
    symtab.ok_or_else(|| invalid("ELF object has no symbol table"))
}

fn validate_symbol_string_table(
    bytes: &[u8],
    table: &ElfTable,
    symtab: &SectionHeader,
) -> Result<SectionHeader> {
    let entry_size =
        u64::try_from(SYMBOL_ENTRY_SIZE).map_err(|_| invalid("ELF symbol entry size overflow"))?;
    if symtab.entsize != entry_size || !symtab.size.is_multiple_of(entry_size) {
        return Err(invalid("unsupported ELF symbol entry size"));
    }
    let link =
        usize::try_from(symtab.link).map_err(|_| invalid("ELF string table link overflow"))?;
    if link == 0 || link >= table.section_count {
        return Err(invalid("ELF symbol table has invalid string table link"));
    }
    let strtab = section_header(bytes, table, link)?;
    if strtab.kind != SHT_STRTAB {
        return Err(invalid("ELF symbol table does not link a string table"));
    }
    Ok(strtab)
}

fn symbol_sections(bytes: &[u8], table: &ElfTable) -> Result<(SectionHeader, SectionHeader)> {
    let symtab = find_symbol_table(bytes, table)?;
    let strtab = validate_symbol_string_table(bytes, table, &symtab)?;
    Ok((symtab, strtab))
}

fn parse_symbol_table(entries: &[u8], strtab: &[u8]) -> Result<Vec<String>> {
    if entries.len() < SYMBOL_ENTRY_SIZE || strtab.is_empty() || strtab[0] != 0 {
        return Err(invalid("invalid ELF symbol or string table"));
    }
    if read_u32(entries, 0)? != 0 {
        return Err(invalid("ELF symbol zero entry has a name"));
    }
    let mut names = Vec::new();
    for entry in entries.as_chunks::<SYMBOL_ENTRY_SIZE>().0.iter().skip(1) {
        if let Some(name) = symbol_name(entry, strtab)? {
            names.push(name);
        }
    }
    Ok(names)
}

fn check_symbol_binding(binding: u8) -> Result<()> {
    if !matches!(binding, STB_LOCAL | STB_GLOBAL | STB_WEAK) {
        return Err(invalid("unsupported ELF symbol binding"));
    }
    Ok(())
}

fn check_symbol_kind(kind: u8) -> Result<()> {
    if !matches!(
        kind,
        STT_NOTYPE | STT_OBJECT | STT_FUNC | STT_COMMON | STT_TLS
    ) {
        return Err(invalid("unsupported ELF symbol type"));
    }
    Ok(())
}

fn check_symbol_section(shndx: u16) -> Result<()> {
    if !matches!(shndx, SHN_UNDEF | SHN_ABS | SHN_COMMON) && shndx >= SHN_LORESERVE {
        return Err(invalid("unsupported ELF symbol section index"));
    }
    Ok(())
}

fn symbol_text(name_offset: u32, strtab: &[u8]) -> Result<Option<String>> {
    if name_offset == 0 {
        return Ok(None);
    }
    let offset =
        usize::try_from(name_offset).map_err(|_| invalid("ELF symbol name offset overflow"))?;
    let raw = c_string(strtab, offset)?;
    let name = std::str::from_utf8(raw).map_err(|_| invalid("ELF symbol name is not UTF-8"))?;
    if name.is_empty() {
        return Ok(None);
    }
    Ok(Some(name.to_owned()))
}

fn symbol_name(entry: &[u8], strtab: &[u8]) -> Result<Option<String>> {
    let name_offset = u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
    let info = entry[4];
    let binding = info >> 4;
    let kind = info & 0x0f;
    if kind == STT_SECTION || kind == STT_FILE {
        return Ok(None);
    }
    check_symbol_binding(binding)?;
    check_symbol_kind(kind)?;
    let shndx = u16::from_le_bytes([entry[6], entry[7]]);
    check_symbol_section(shndx)?;
    symbol_text(name_offset, strtab)
}

fn c_string(strtab: &[u8], offset: usize) -> Result<&[u8]> {
    let tail = strtab
        .get(offset..)
        .ok_or_else(|| invalid("ELF symbol name offset out of bounds"))?;
    let end = tail
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(|| invalid("unterminated ELF symbol name"))?;
    Ok(&tail[..end])
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| invalid("ELF offset overflow"))?;
    let raw = bytes
        .get(offset..end)
        .ok_or_else(|| invalid("truncated ELF field"))?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| invalid("ELF offset overflow"))?;
    let raw = bytes
        .get(offset..end)
        .ok_or_else(|| invalid("truncated ELF field"))?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| invalid("ELF offset overflow"))?;
    let raw = bytes
        .get(offset..end)
        .ok_or_else(|| invalid("truncated ELF field"))?;
    let array = <[u8; 8]>::try_from(raw).map_err(|_| invalid("truncated ELF field"))?;
    Ok(u64::from_le_bytes(array))
}

fn hash_material(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hash_usize(hasher, bytes.len());
    hasher.update(bytes);
}

fn hash_usize(hasher: &mut blake3::Hasher, value: usize) {
    hasher.update(&u128::try_from(value).unwrap_or(u128::MAX).to_le_bytes());
}

fn hash_trust(hasher: &mut blake3::Hasher, trust: &TrustScope) {
    match trust {
        TrustScope::Untrusted => {
            hasher.update(&[0]);
        }
        TrustScope::Trusted {
            workspace_root,
            capabilities,
        } => {
            hasher.update(&[1, *capabilities]);
            hash_material(hasher, workspace_root.as_os_str().as_encoded_bytes());
        }
    }
}

fn hash_object(hasher: &mut blake3::Hasher, object: &ObjectIdentity) {
    hash_material(hasher, object.logical_path.as_bytes());
    hasher.update(object.blob_digest.as_bytes());
    hasher.update(&object.byte_len.to_le_bytes());
}

fn encode_projection(format: u32, key: SnapshotHash, names: &[String]) -> Result<Vec<u8>> {
    let count = u32::try_from(names.len()).map_err(|_| invalid("too many projected symbols"))?;
    let mut out = Vec::with_capacity(PROJECTION_HEADER_LEN + CHECKSUM_LEN);
    out.extend_from_slice(&PROJECTION_MAGIC);
    out.extend_from_slice(&format.to_le_bytes());
    out.extend_from_slice(key.as_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    for name in names {
        let len =
            u32::try_from(name.len()).map_err(|_| invalid("projected symbol name too long"))?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    let checksum = SnapshotHash::hash_bytes(&out);
    out.extend_from_slice(checksum.as_bytes());
    Ok(out)
}

fn verify_projection_envelope(
    bytes: &[u8],
    format: u32,
    key: SnapshotHash,
) -> Result<(&[u8], u32)> {
    if bytes.len() < PROJECTION_HEADER_LEN + CHECKSUM_LEN {
        return Err(invalid("truncated symbol projection"));
    }
    let body_len = bytes.len() - CHECKSUM_LEN;
    let body = &bytes[..body_len];
    let expected_checksum = SnapshotHash::hash_bytes(body);
    if bytes[body_len..] != expected_checksum.as_bytes()[..] {
        return Err(invalid("corrupt symbol projection checksum"));
    }
    if body.get(..4) != Some(&PROJECTION_MAGIC[..]) {
        return Err(invalid("unsupported symbol projection magic"));
    }
    let mut position = 4;
    let stored_format = take_u32(body, &mut position)?;
    if stored_format != format {
        return Err(invalid("unsupported symbol projection format"));
    }
    let key_end = position
        .checked_add(32)
        .ok_or_else(|| invalid("symbol projection key overflow"))?;
    let stored_key = body
        .get(position..key_end)
        .ok_or_else(|| invalid("truncated symbol projection"))?;
    if stored_key != key.as_bytes().as_slice() {
        return Err(invalid("symbol projection key mismatch"));
    }
    position = key_end;
    let count = take_u32(body, &mut position)?;
    Ok((body, count))
}

fn take_projection_name(body: &[u8], position: &mut usize) -> Result<String> {
    let len = usize::try_from(take_u32(body, position)?)
        .map_err(|_| invalid("symbol projection name length overflow"))?;
    let end = position
        .checked_add(len)
        .ok_or_else(|| invalid("symbol projection name overflow"))?;
    let raw = body
        .get(*position..end)
        .ok_or_else(|| invalid("truncated symbol projection"))?;
    let name = std::str::from_utf8(raw).map_err(|_| invalid("non-UTF-8 symbol projection name"))?;
    *position = end;
    Ok(name.to_owned())
}

fn decode_projection(bytes: &[u8], format: u32, key: SnapshotHash) -> Result<Vec<String>> {
    let (body, count) = verify_projection_envelope(bytes, format, key)?;
    let mut position = PROJECTION_HEADER_LEN;
    let mut names: Vec<String> = Vec::new();
    for _ in 0..count {
        let name = take_projection_name(body, &mut position)?;
        if names
            .last()
            .is_some_and(|previous| previous.as_str() >= name.as_str())
        {
            return Err(invalid("unsorted or duplicate symbol projection name"));
        }
        names.push(name);
    }
    if position != body.len() {
        return Err(invalid("trailing bytes in symbol projection"));
    }
    Ok(names)
}

fn take_u32(bytes: &[u8], position: &mut usize) -> Result<u32> {
    let end = position
        .checked_add(4)
        .ok_or_else(|| invalid("symbol projection offset overflow"))?;
    let raw = bytes
        .get(*position..end)
        .ok_or_else(|| invalid("truncated symbol projection"))?;
    *position = end;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}
