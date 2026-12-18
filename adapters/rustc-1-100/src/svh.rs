//! `I09`/`I10` semantic/object fingerprints and ELF `.rmeta` SVH repacking (`SPEC.md` 3.2, 4.4).

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Command;

use crabinary::adapter::{I09Summary, I10Summary, SnapshotHash};
use crabinary::error::CrabinaryError;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LOCAL_CRATE};
use rustc_metadata::METADATA_HEADER;
use rustc_middle::mir::Body;
use rustc_middle::mir::visit::Visitor;
use rustc_middle::mono::MonoItem;
use rustc_middle::ty::{self, TyCtxt, TypingEnv};
use rustc_span::{BytePos, CachingSourceMapView, Span, char_width};
use rustc_structures::CrateType;
use rustc_trait_selection::infer::{InferCtxtExt, TyCtxtInferExt};

/// Fixed byte offset of the 16-byte SVH `Fingerprint` after `METADATA_HEADER` + two `u64` positions.
pub const CRATE_HASH_OFFSET: usize = METADATA_HEADER.len() + 16;

/// Length of a `rustc` `Fingerprint` / `Svh` in bytes.
pub const CRATE_HASH_LEN: usize = 16;

const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
const ELF_CLASS_64: u8 = 2;
const ELF_DATA_LE: u8 = 1;
const ELF64_HEADER_LEN: usize = 64;
const ELF64_SHDR_MIN_LEN: usize = 64;

fn ar_decimal(field: &[u8]) -> Option<u64> {
    let digits = std::str::from_utf8(field).ok()?.trim_end_matches(' ');
    if !digits.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    digits.parse().ok()
}

fn ar_member_size(
    file: &fs::File,
    header: &[u8; 60],
    at: u64,
    len: u64,
) -> io::Result<Option<u64>> {
    let Some(size) = ar_decimal(&header[48..58]) else {
        return Ok(None);
    };
    if &header[58..] != b"`\n" || size > len - at {
        return Ok(None);
    }
    if !size.is_multiple_of(2) {
        if size == len - at {
            return Ok(None);
        }
        let mut padding = [0];
        file.read_exact_at(&mut padding, at + size)?;
        if padding != *b"\n" {
            return Ok(None);
        }
    }
    Ok(Some(size))
}

/// GNU archives use `/offset` for names in the `//` member. Only the two
/// metadata names need to be distinguished from ordinary object names.
fn archive_name<'a>(
    file: &fs::File,
    field: &'a [u8],
    names: (u64, u64),
    scratch: &'a mut [u8; 18],
) -> io::Result<Option<&'a [u8]>> {
    let Some(reference) = field.strip_prefix(b"/") else {
        return Ok(field.strip_suffix(b"/").filter(|name| !name.is_empty()));
    };
    let Some(index) = ar_decimal(reference) else {
        return Ok(None);
    };
    let (start, size) = names;
    if index >= size {
        return Ok(None);
    }
    let before = u64::from(index != 0);
    let count =
        usize::try_from((size - index + before).min(18)).map_err(|_| io::ErrorKind::InvalidData)?;
    file.read_exact_at(&mut scratch[..count], start + index - before)?;
    if index != 0 && scratch[0] != b'\n' {
        return Ok(None);
    }
    let tail = &scratch[usize::from(index != 0)..count];
    let name = match tail.windows(2).position(|end| end == b"/\n") {
        Some(end) => &tail[..end],
        None if size - index > 17 => tail,
        None => return Ok(None),
    };
    Ok((!name.is_empty() && name[0] != b'\n').then_some(name))
}

/// Walk every member, including those after metadata, without advancing the
/// file cursor used to hash the complete output.
pub(crate) fn valid_native_archive(file: &fs::File, ty: CrateType) -> io::Result<bool> {
    let len = file.metadata()?.len();
    let mut magic = [0; 8];
    if len < 8 {
        return Ok(false);
    }
    file.read_exact_at(&mut magic, 0)?;
    if &magic != b"!<arch>\n" {
        return Ok(false);
    }

    let mut at = 8;
    let mut names = (0, 0);
    let mut metadata = false;
    let mut payload = false;
    let mut header = [0; 60];
    while at < len {
        if len - at < 60 {
            return Ok(false);
        }
        file.read_exact_at(&mut header, at)?;
        at += 60;
        let Some(size) = ar_member_size(file, &header, at, len)? else {
            return Ok(false);
        };
        let start = at;
        at += size + size % 2;
        let Some(last) = header[..16].iter().rposition(|&byte| byte != b' ') else {
            return Ok(false);
        };
        let field = &header[..=last];
        match field {
            b"/" | b"/SYM64/" => continue,
            b"//" => {
                names = (start, size);
                continue;
            }
            _ => {}
        }
        let mut scratch = [0; 18];
        let Some(name) = archive_name(file, field, names, &mut scratch)? else {
            return Ok(false);
        };
        match (ty, name) {
            (CrateType::Rlib, b"lib.rmeta") => {
                if metadata || !valid_archive_metadata(file, start, size)? {
                    return Ok(false);
                }
                metadata = true;
            }
            (CrateType::StaticLib, _)
                if !payload && !matches!(name, b"lib.rmeta" | b"lib.rmeta-link") =>
            {
                payload = native_object(file, start, size)?;
            }
            _ => {}
        }
    }
    Ok(match ty {
        CrateType::Rlib => metadata,
        CrateType::StaticLib => payload,
        _ => false,
    })
}

fn native_object(file: &fs::File, start: u64, size: u64) -> io::Result<bool> {
    if size < 64 {
        return Ok(false);
    }
    let mut header = [0; ELF64_HEADER_LEN];
    file.read_exact_at(&mut header, start)?;
    if header.starts_with(b"BC\xc0\xde") || header.starts_with(b"\xde\xc0\x17\x0b") {
        return Ok(true);
    }
    let table = le_word(&header, 40);
    let count = u64::from(u16::from_le_bytes([header[60], header[61]]));
    Ok(header.starts_with(b"\x7fELF\x02\x01\x01")
        && header[16..18] == 1_u16.to_le_bytes()
        && header[18..20] == 62_u16.to_le_bytes()
        && header[58..60] == 64_u16.to_le_bytes()
        && (64..=size).contains(&table)
        && count.max(1) <= (size - table) / 64)
}

fn valid_archive_metadata(file: &fs::File, base: u64, size: u64) -> io::Result<bool> {
    const END: &[u8] = b"rust-end-file";
    const VERSION: usize = CRATE_HASH_OFFSET + CRATE_HASH_LEN;
    let mut header = [0; ELF64_HEADER_LEN];
    if size < 64 {
        return Ok(false);
    }
    file.read_exact_at(&mut header, base)?;
    let (offset, len) = if header.starts_with(&ELF_MAGIC) {
        let Some(region) = elf_rmeta(&header, size, |at, bytes| {
            file.read_exact_at(bytes, base + at)
        })?
        else {
            return Ok(false);
        };
        region
    } else {
        (0, size)
    };
    if len < 64 {
        return Ok(false);
    }
    let start = base + offset;
    if offset != 0 {
        file.read_exact_at(&mut header, start)?;
    }
    if validate_metadata_slice(&header).is_err() {
        return Ok(false);
    }
    let root = le_word(&header, METADATA_HEADER.len());
    let unhashed = le_word(&header, METADATA_HEADER.len() + 8);
    let end = len - u64::try_from(END.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    let version_len = header[VERSION];
    let sentinel = u64::try_from(VERSION + 1).map_err(|_| io::ErrorKind::InvalidData)?
        + u64::from(version_len);
    if !(6..128).contains(&version_len)
        || !header[VERSION + 1..].starts_with(b"rustc ")
        || root <= sentinel
        || root >= end
        || (unhashed == 0 && root != sentinel + 1)
        || (unhashed != 0 && (unhashed <= root || unhashed >= end))
    {
        return Ok(false);
    }
    let mut marker = [0];
    file.read_exact_at(&mut marker, start + sentinel)?;
    let mut footer = [0; END.len()];
    file.read_exact_at(&mut footer, start + end)?;
    Ok(marker == [0xc1] && footer == END)
}

/// Reads the 16-byte SVH from an `.rmeta` file (ELF `.rmeta` section or raw `METADATA_HEADER`).
///
/// # Errors
///
/// Returns [`CrabinaryError::Io`] or [`CrabinaryError::InvalidInput`] if the file is not valid `.rmeta`.
pub fn read_rmeta_svh(path: &Path) -> Result<[u8; CRATE_HASH_LEN], CrabinaryError> {
    let bytes = fs::read(path).map_err(|err| CrabinaryError::io_path("read .rmeta", path, err))?;
    let hash_off = locate_rmeta_crate_hash_offset(&bytes)?;
    let slice = bytes
        .get(hash_off..hash_off + CRATE_HASH_LEN)
        .ok_or_else(|| CrabinaryError::InvalidInput {
            context: "svh::read_rmeta_svh",
            detail: format!("truncated .rmeta SVH at offset {hash_off}"),
        })?;
    let mut out = [0_u8; CRATE_HASH_LEN];
    out.copy_from_slice(slice);
    Ok(out)
}

/// Patches `CRATE_HASH_OFFSET` (`24..40`) inside a standalone `.rmeta` file atomically.
///
/// # Errors
///
/// Returns [`CrabinaryError::Io`] or [`CrabinaryError::InvalidInput`] if the `.rmeta` layout is invalid.
pub fn patch_rmeta_svh(path: &Path, svh: [u8; CRATE_HASH_LEN]) -> Result<(), CrabinaryError> {
    let mut bytes = fs::read(path)
        .map_err(|err| CrabinaryError::io_path("read .rmeta for patch", path, err))?;
    let hash_off = locate_rmeta_crate_hash_offset(&bytes)?;
    let slot = bytes
        .get_mut(hash_off..hash_off + CRATE_HASH_LEN)
        .ok_or_else(|| CrabinaryError::InvalidInput {
            context: "svh::patch_rmeta_svh",
            detail: format!("truncated .rmeta SVH at offset {hash_off}"),
        })?;
    slot.copy_from_slice(&svh);

    let tmp_path = path.with_extension("rmeta.svh.tmp");
    fs::write(&tmp_path, &bytes)
        .map_err(|err| CrabinaryError::io_path("write patched .rmeta", &tmp_path, err))?;
    fs::rename(&tmp_path, path)
        .map_err(|err| CrabinaryError::io_path("commit patched .rmeta", path, err))?;
    Ok(())
}

/// Reads the 16-byte SVH from `lib.rmeta` inside an `.rlib` archive via GNU `ar`.
///
/// # Errors
///
/// Returns an error if `ar` fails or `lib.rmeta` cannot be parsed.
pub fn read_rlib_svh(rlib_path: &Path) -> Result<[u8; CRATE_HASH_LEN], CrabinaryError> {
    let abs = fs::canonicalize(rlib_path)
        .map_err(|err| CrabinaryError::io_path("canonicalize .rlib", rlib_path, err))?;
    let output = Command::new("/usr/bin/ar")
        .arg("p")
        .arg(&abs)
        .arg("lib.rmeta")
        .output()
        .map_err(|err| CrabinaryError::io_path("read .rlib metadata", rlib_path, err))?;
    if !output.status.success() {
        return Err(CrabinaryError::Process {
            program: "ar".to_owned(),
            detail: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    let offset = locate_rmeta_crate_hash_offset(&output.stdout)?;
    let mut hash = [0; CRATE_HASH_LEN];
    hash.copy_from_slice(&output.stdout[offset..offset + CRATE_HASH_LEN]);
    Ok(hash)
}

/// Repacks `lib.rmeta` inside an `.rlib` archive via GNU `ar` with a target 16-byte SVH.
///
/// # Errors
///
/// Returns an error if GNU `ar` fails or `lib.rmeta` is missing or corrupt.
pub fn patch_rlib_svh(rlib_path: &Path, svh: [u8; CRATE_HASH_LEN]) -> Result<(), CrabinaryError> {
    let work_dir = create_ar_scratch_dir(rlib_path)?;
    let result = patch_rlib_svh_in_dir(rlib_path, &work_dir, svh);
    let _ = fs::remove_dir_all(&work_dir);
    result
}

fn patch_rlib_svh_in_dir(
    rlib_path: &Path,
    work_dir: &Path,
    svh: [u8; CRATE_HASH_LEN],
) -> Result<(), CrabinaryError> {
    let abs_rlib = fs::canonicalize(rlib_path)
        .map_err(|err| CrabinaryError::io_path("canonicalize .rlib", rlib_path, err))?;
    run_ar(work_dir, &["x"], &abs_rlib, "lib.rmeta")?;
    patch_rmeta_svh(&work_dir.join("lib.rmeta"), svh)?;
    run_ar(work_dir, &["rD"], &abs_rlib, "lib.rmeta")?;
    Ok(())
}

fn create_ar_scratch_dir(rlib_path: &Path) -> Result<std::path::PathBuf, CrabinaryError> {
    let parent = rlib_path.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let stem = rlib_path
        .file_name()
        .map_or_else(|| "rlib".to_owned(), |n| n.to_string_lossy().into_owned());
    let dir = parent.join(format!(".crabinary-ar-{stem}-{pid}"));
    fs::create_dir(&dir)
        .map_err(|err| CrabinaryError::io_path("create ar scratch dir", &dir, err))?;
    Ok(dir)
}

fn run_ar(
    work_dir: &Path,
    flags: &[&str],
    rlib_abs: &Path,
    member: &str,
) -> Result<(), CrabinaryError> {
    let output = Command::new("/usr/bin/ar")
        .current_dir(work_dir)
        .args(flags)
        .arg(rlib_abs)
        .arg(member)
        .output()
        .map_err(|err| CrabinaryError::io_path("run ar", rlib_abs, err))?;
    if !output.status.success() {
        return Err(CrabinaryError::Process {
            program: "ar".to_owned(),
            detail: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}

/// Locates the 16-byte SVH offset inside ELF `.rmeta` bytes or raw `METADATA_HEADER` bytes.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] if neither a valid ELF `.rmeta` section nor a raw
/// `METADATA_HEADER` is found.
pub fn locate_rmeta_crate_hash_offset(bytes: &[u8]) -> Result<usize, CrabinaryError> {
    if bytes.starts_with(&ELF_MAGIC) {
        let header = bytes
            .first_chunk::<ELF64_HEADER_LEN>()
            .ok_or_else(|| invalid_elf("ELF header truncated"))?;
        let len = u64::try_from(bytes.len()).map_err(|_| invalid_elf("ELF length overflow"))?;
        let (offset, size) = elf_rmeta(header, len, |at, dest| {
            let at = usize::try_from(at).map_err(|_| io::ErrorKind::InvalidData)?;
            dest.copy_from_slice(&bytes[at..at + dest.len()]);
            Ok(())
        })
        .map_err(|_| invalid_elf("ELF offset overflow"))?
        .ok_or_else(|| invalid_elf("invalid or missing `.rmeta` section in ELF object"))?;
        let sec_off =
            usize::try_from(offset).map_err(|_| invalid_elf("section offset overflow"))?;
        let sec_size = usize::try_from(size).map_err(|_| invalid_elf("section size overflow"))?;
        let section = bytes
            .get(sec_off..sec_off.saturating_add(sec_size))
            .ok_or_else(|| CrabinaryError::InvalidInput {
                context: "svh::locate_rmeta_crate_hash_offset",
                detail: "ELF .rmeta section extends past end of file".to_owned(),
            })?;
        validate_metadata_slice(section)?;
        return Ok(sec_off + CRATE_HASH_OFFSET);
    }
    validate_metadata_slice(bytes)?;
    Ok(CRATE_HASH_OFFSET)
}

fn validate_metadata_slice(section: &[u8]) -> Result<(), CrabinaryError> {
    if !section.starts_with(METADATA_HEADER) {
        return Err(CrabinaryError::InvalidInput {
            context: "svh::validate_metadata_slice",
            detail: "missing rustc METADATA_HEADER".to_owned(),
        });
    }
    if section.len() < CRATE_HASH_OFFSET + CRATE_HASH_LEN {
        return Err(CrabinaryError::InvalidInput {
            context: "svh::validate_metadata_slice",
            detail: "metadata payload shorter than SVH header".to_owned(),
        });
    }
    Ok(())
}

fn le_word(bytes: &[u8; ELF64_HEADER_LEN], at: usize) -> u64 {
    u64::from_le_bytes(std::array::from_fn(|i| bytes[at + i]))
}

fn elf_region(section: &[u8; ELF64_SHDR_MIN_LEN], len: u64) -> Option<(u64, u64)> {
    let start = le_word(section, 24);
    let size = le_word(section, 32);
    (start <= len && size <= len - start).then_some((start, size))
}

/// The same bounded section lookup works on standalone bytes and on a
/// subrange of an archive. The reader sees only member-relative offsets.
fn elf_rmeta(
    header: &[u8; ELF64_HEADER_LEN],
    len: u64,
    read: impl Fn(u64, &mut [u8]) -> io::Result<()>,
) -> io::Result<Option<(u64, u64)>> {
    let table = le_word(header, 40);
    let half = |i: usize| u64::from(u16::from_le_bytes([header[i], header[i + 1]]));
    let stride = half(58);
    let count = half(60);
    let strings = half(62);
    if header[4] != ELF_CLASS_64
        || header[5] != ELF_DATA_LE
        || stride < 64
        || strings >= count
        || table > len
        || count > (len - table) / stride
    {
        return Ok(None);
    }
    let mut section = [0; ELF64_SHDR_MIN_LEN];
    read(table + strings * stride, &mut section)?;
    let Some((names, size)) = elf_region(&section, len) else {
        return Ok(None);
    };
    for index in 0..count {
        read(table + index * stride, &mut section)?;
        let name = u64::from(u32::from_le_bytes(std::array::from_fn(|i| section[i])));
        if name > size || size - name < 7 {
            continue;
        }
        let mut text = [0; 7];
        read(names + name, &mut text)?;
        if &text == b".rmeta\0" {
            return Ok(elf_region(&section, len));
        }
    }
    Ok(None)
}

fn invalid_elf(detail: &str) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "svh::elf_rmeta",
        detail: detail.to_owned(),
    }
}

/// Computes the seven-part `I09` semantic fingerprint from analyzed `TyCtxt` state.
#[must_use]
pub fn compute_i09_summary(tcx: TyCtxt<'_>) -> I09Summary {
    let mut meta_hasher = blake3::Hasher::new();
    let mut layout_hasher = blake3::Hasher::new();
    let mut auto_hasher = blake3::Hasher::new();
    let mut const_hasher = blake3::Hasher::new();
    let mut generic_hasher = blake3::Hasher::new();
    let mut inline_hasher = blake3::Hasher::new();
    let mut generic_positions = MirPositions::default();
    let mut inline_positions = MirPositions::default();
    let mut vtable_hasher = blake3::Hasher::new();

    let mut local_defs: Vec<_> = tcx.hir_crate_items(()).definitions().collect();
    local_defs.sort_by_key(|&ld| tcx.def_path_hash(ld.to_def_id()));

    hash_source_contract(tcx, &local_defs, &mut meta_hasher);
    let mut auto_traits = Vec::new();
    let eff_vis = tcx.effective_visibilities(());
    for local_def in local_defs {
        let def_id = local_def.to_def_id();
        let def_kind = tcx.def_kind(def_id);
        let is_exported = eff_vis.is_exported(local_def) || tcx.visibility(def_id).is_public();

        if is_exported || matches!(def_kind, DefKind::Impl { .. }) {
            hash_exported_metadata(tcx, def_id, def_kind, &mut meta_hasher);
        }

        if is_exported && matches!(def_kind, DefKind::Struct | DefKind::Enum | DefKind::Union) {
            if auto_traits.is_empty() {
                auto_traits.extend(
                    tcx.all_traits_including_private()
                        .filter(|id| tcx.trait_is_auto(*id)),
                );
                auto_traits.sort_by_key(|id| tcx.def_path_hash(*id));
            }
            hash_adt_layout_and_auto_traits(
                tcx,
                def_id,
                &auto_traits,
                &mut layout_hasher,
                &mut auto_hasher,
            );
        }

        if is_exported
            && matches!(def_kind, DefKind::Const | DefKind::AssocConst)
            && tcx.hir_maybe_body_owned_by(local_def).is_some()
        {
            hash_exported_const(tcx, def_id, &mut const_hasher);
        }

        if matches!(
            def_kind,
            DefKind::Fn | DefKind::AssocFn | DefKind::Closure | DefKind::SyntheticCoroutineBody
        ) && tcx.is_mir_available(def_id)
        {
            let (hasher, positions) = if tcx.generics_of(def_id).requires_monomorphization(tcx) {
                (&mut generic_hasher, &mut generic_positions)
            } else if tcx.cross_crate_inlinable(local_def) {
                (&mut inline_hasher, &mut inline_positions)
            } else {
                continue;
            };
            hash_mir_body(tcx, def_id, hasher);
            positions.visit_span(tcx.def_span(def_id));
            positions.visit_body(tcx.optimized_mir(def_id));
        }

        if is_exported && def_kind == DefKind::Trait && tcx.is_dyn_compatible(def_id) {
            hash_trait_vtable(tcx, def_id, &mut vtable_hasher);
        }
    }

    generic_positions.hash(tcx, &mut generic_hasher);
    inline_positions.hash(tcx, &mut inline_hasher);

    I09Summary {
        metadata_hash: finalize_hash(&meta_hasher),
        layout_hash: finalize_hash(&layout_hasher),
        auto_traits_hash: finalize_hash(&auto_hasher),
        const_eval_hash: finalize_hash(&const_hasher),
        generic_bodies_hash: finalize_hash(&generic_hasher),
        inline_bodies_hash: finalize_hash(&inline_hasher),
        vtable_hash: finalize_hash(&vtable_hasher),
    }
}

fn private_body(tcx: TyCtxt<'_>, id: rustc_hir::def_id::LocalDefId) -> Option<Span> {
    if tcx.def_kind(id) != DefKind::Fn
        || tcx.is_const_fn(id)
        || !tcx.is_mir_available(id)
        || tcx.generics_of(id).requires_monomorphization(tcx)
        || tcx.cross_crate_inlinable(id)
        || tcx.codegen_fn_attrs(id).contains_extern_indicator()
    {
        return None;
    }
    let output = tcx
        .fn_sig(id)
        .instantiate_identity()
        .skip_norm_wip()
        .output()
        .skip_binder();
    if !output.is_primitive() && !output.is_unit() {
        return None;
    }
    let span = tcx.hir_maybe_body_owned_by(id)?.value.span;
    (!span.is_dummy() && !span.from_expansion()).then_some(span)
}

/// Include all source except implementation-only function bodies. For expansion, generated
/// inputs and nested declarations, retain rustc's wider dependency hash instead of guessing.
fn hash_source_contract(
    tcx: TyCtxt<'_>,
    defs: &[rustc_hir::def_id::LocalDefId],
    hash: &mut blake3::Hasher,
) {
    let mut spans: Vec<_> = if tcx.needs_metadata() {
        defs.iter()
            .filter_map(|id| private_body(tcx, *id))
            .collect()
    } else {
        Vec::new()
    };
    spans.sort_unstable_by_key(|s| s.lo());
    let mut uncertain = defs.iter().any(|id| {
        !matches!(tcx.def_kind(*id), DefKind::Use | DefKind::ExternCrate)
            && tcx.def_span(*id).from_expansion()
    }) || !tcx.sess.file_depinfo.borrow().is_empty()
        || !tcx.sess.env_depinfo.borrow().is_empty();
    let mut spans = spans.into_iter().peekable();
    for file in tcx.sess.source_map().files().iter() {
        if file.cnum != LOCAL_CRATE {
            continue;
        }
        let Some(src) = &file.src else {
            continue;
        };
        let mut offset = 0;
        while let Some(&span) = spans.peek() {
            if span.lo() >= file.end_position() {
                break;
            }
            spans.next();
            if span.lo() < file.start_pos || span.hi() > file.end_position() {
                uncertain = true;
                continue;
            }
            let lo = file.relative_position(span.lo()).0 as usize;
            let hi = file.relative_position(span.hi()).0 as usize;
            let Some(body) = src.get(lo..hi).filter(|_| lo >= offset) else {
                uncertain = true;
                continue;
            };
            if body.contains(['!', '#'])
                || body
                    .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .any(|word| {
                        matches!(
                            word,
                            "impl"
                                | "fn"
                                | "trait"
                                | "mod"
                                | "const"
                                | "static"
                                | "extern"
                                | "type"
                                | "enum"
                                | "struct"
                                | "union"
                        )
                    })
            {
                uncertain = true;
            }
            hash.update(&src.as_bytes()[offset..lo]);
            hash.update(&[0xff]);
            offset = hi;
        }
        hash.update(&src.as_bytes()[offset..]);
        hash.update(&[0xfe]);
    }
    if tcx.needs_metadata() && (uncertain || spans.next().is_some()) {
        hash.update(&tcx.crate_hash(LOCAL_CRATE).as_u128().to_le_bytes());
    }
    for &dependency in tcx.crates(()) {
        hash.update(&tcx.crate_hash(dependency).as_u128().to_le_bytes());
    }
}

fn finalize_hash(hasher: &blake3::Hasher) -> SnapshotHash {
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

fn hash_exported_metadata(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    def_kind: DefKind,
    hasher: &mut blake3::Hasher,
) {
    let mut buf = String::new();
    let dph = tcx.def_path_hash(def_id);
    let _ = write!(buf, "{:?}:{:?}:{:?}", dph, def_kind, tcx.visibility(def_id));

    if matches!(def_kind, DefKind::Fn | DefKind::AssocFn) {
        let sig = tcx.fn_sig(def_id).instantiate_identity();
        let _ = write!(buf, "|sig={sig:?}");
    }
    if matches!(
        def_kind,
        DefKind::Struct
            | DefKind::Enum
            | DefKind::Union
            | DefKind::TyAlias
            | DefKind::Const
            | DefKind::AssocConst
            | DefKind::Static { .. }
            | DefKind::Field
    ) {
        let ty = tcx.type_of(def_id).instantiate_identity();
        let _ = write!(buf, "|ty={ty:?}");
    }
    if matches!(def_kind, DefKind::Struct | DefKind::Enum | DefKind::Union) {
        let adt = tcx.adt_def(def_id);
        let _ = write!(
            buf,
            "|repr={:?}|variants={}",
            adt.repr(),
            adt.variants().len()
        );
        for variant in adt.variants() {
            let _ = write!(buf, "|v={}:{:?}", variant.name, variant.discr);
            for field in &variant.fields {
                if tcx.visibility(field.did).is_public() {
                    let _ = write!(buf, "|pubf={}:{:?}", field.name, field.vis);
                }
            }
        }
    }
    if def_kind == DefKind::Trait {
        let tdef = tcx.trait_def(def_id);
        let _ = write!(buf, "|trait={:?}", tdef.safety);
    }
    if let DefKind::Impl { of_trait } = def_kind {
        let self_ty = tcx.type_of(def_id).instantiate_identity();
        let _ = write!(buf, "|impl_self={self_ty:?}");
        if of_trait {
            let trait_ref = tcx.impl_trait_ref(def_id).instantiate_identity();
            let _ = write!(buf, "|impl_trait={trait_ref:?}");
        }
    }

    hasher.update(&(buf.len() as u64).to_le_bytes());
    hasher.update(buf.as_bytes());
}

fn hash_adt_layout_and_auto_traits(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    auto_traits: &[DefId],
    layout_hasher: &mut blake3::Hasher,
    auto_hasher: &mut blake3::Hasher,
) {
    let adt = tcx.adt_def(def_id);
    let args = ty::GenericArgs::identity_for_item(tcx, def_id);
    let mut field_sig = String::new();
    let _ = write!(
        field_sig,
        "{:?}|repr={:?}",
        tcx.def_path_hash(def_id),
        adt.repr()
    );
    for variant in adt.variants() {
        for field in &variant.fields {
            let fty = field.ty(tcx, args);
            let _ = write!(field_sig, "|{}:{fty:?}", field.name);
        }
    }
    layout_hasher.update(field_sig.as_bytes());

    let typing_env = TypingEnv::post_analysis(tcx, def_id);
    let adt_ty = tcx.type_of(def_id).instantiate_identity().skip_norm_wip();
    if !tcx.generics_of(def_id).requires_monomorphization(tcx)
        && let Ok(layout) = tcx.layout_of(typing_env.as_query_input(adt_ty))
    {
        let mut lbuf = String::new();
        let _ = write!(
            lbuf,
            "size={}|align={}|repr={:?}|fields={:?}|variants={:?}",
            layout.size.bytes(),
            layout.align.abi.bytes(),
            layout.layout.backend_repr(),
            layout.fields,
            layout.variants
        );
        layout_hasher.update(lbuf.as_bytes());
    }

    let infcx = tcx.infer_ctxt().build(ty::TypingMode::PostAnalysis);
    let param_env = tcx.param_env(def_id);
    let mut abuf = String::new();
    let _ = write!(abuf, "{:?}", tcx.def_path_hash(def_id));
    for &trait_id in auto_traits {
        let result = infcx.type_implements_trait(trait_id, [adt_ty], param_env);
        let _ = write!(abuf, "|{:?}={result:?}", tcx.def_path_hash(trait_id));
    }
    auto_hasher.update(abuf.as_bytes());
}

fn hash_exported_const(tcx: TyCtxt<'_>, def_id: DefId, hasher: &mut blake3::Hasher) {
    let mut buf = format!("{:?}", tcx.def_path_hash(def_id));
    if !tcx.generics_of(def_id).requires_monomorphization(tcx) {
        let eval = tcx.const_eval_poly(def_id);
        let _ = write!(buf, "|val={eval:?}");
    }
    hasher.update(buf.as_bytes());
}

/// Keep the MIR visit ordinal when sorting positions so each instruction remains
/// bound to its own location. Source order lets us measure each line prefix once.
#[derive(Default)]
struct MirPositions(Vec<(BytePos, usize)>);

impl Visitor<'_> for MirPositions {
    fn visit_span(&mut self, span: Span) {
        if span.is_dummy() {
            return;
        }
        self.0.push((span.lo(), self.0.len()));
        self.0.push((span.hi(), self.0.len()));
        if span.from_expansion()
            && let Some(caller) = span.ctxt().outer_expn().expansion_cause()
        {
            self.0.push((caller.lo(), self.0.len()));
        }
    }
}

impl MirPositions {
    fn hash(mut self, tcx: TyCtxt<'_>, hasher: &mut blake3::Hasher) {
        if self.0.is_empty() {
            return;
        }
        self.0.sort_unstable();
        let mut map = CachingSourceMapView::new(tcx.sess.source_map());
        let mut previous_file = None;
        let mut cursor = 0;
        let mut char_column = 0_usize;
        let mut display_column = 0;
        let mut unresolved = false;
        for (pos, ordinal) in self.0 {
            let Some((file, line, column)) = map.byte_pos_to_line_and_col(pos) else {
                unresolved = true;
                break;
            };
            if previous_file != Some(file.start_pos) {
                hash_field(hasher, &format!("{:?}", file.stable_id));
                previous_file = Some(file.start_pos);
            }
            let line_start = pos.0 - column.0;
            if cursor < line_start {
                cursor = line_start;
                char_column = 0;
                display_column = 0;
            }
            let start = (cursor - file.start_pos.0) as usize;
            let end = file.relative_position(pos).0 as usize;
            if file.cnum == LOCAL_CRATE {
                let Some(part) = file.src.as_ref().and_then(|src| src.get(start..end)) else {
                    unresolved = true;
                    break;
                };
                for ch in part.chars() {
                    char_column += 1;
                    display_column += char_width(ch);
                }
            }
            cursor = pos.0;
            hasher.update(&ordinal.to_le_bytes());
            hasher.update(&line.to_le_bytes());
            hasher.update(&column.0.to_le_bytes());
            hasher.update(&char_column.to_le_bytes());
            hasher.update(&display_column.to_le_bytes());
        }
        if unresolved && tcx.needs_metadata() {
            hasher.update(&tcx.crate_hash(LOCAL_CRATE).as_u128().to_le_bytes());
        }
    }
}

fn hash_mir_body<'tcx>(tcx: TyCtxt<'tcx>, def_id: DefId, hasher: &mut blake3::Hasher) {
    let body: &Body<'tcx> = tcx.optimized_mir(def_id);
    let mut buf = format!(
        "{:?}|arg_count={}|locals={}",
        tcx.def_path_hash(def_id),
        body.arg_count,
        body.local_decls.len()
    );
    for decl in &body.local_decls {
        let _ = write!(buf, "|{:?}", decl.ty);
    }
    for (bb, data) in body.basic_blocks.iter_enumerated() {
        let _ = write!(buf, "|bb{}:cleanup={}", bb.index(), data.is_cleanup);
        for stmt in &data.statements {
            let _ = write!(buf, "|s={:?}", stmt.kind);
        }
        let _ = write!(buf, "|t={:?}", data.terminator().kind);
    }
    hasher.update(&(buf.len() as u64).to_le_bytes());
    hasher.update(buf.as_bytes());
}

fn hash_trait_vtable(tcx: TyCtxt<'_>, def_id: DefId, hasher: &mut blake3::Hasher) {
    let entries = tcx.own_existential_vtable_entries(def_id);
    let mut buf = format!("{:?}|entries={}", tcx.def_path_hash(def_id), entries.len());
    for entry in entries {
        let _ = write!(buf, "|{entry:?}");
    }
    hasher.update(buf.as_bytes());
}

fn hash_field(hash: &mut blake3::Hasher, value: &str) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

/// Computes the five-part `I10` object/companion fingerprint (`SPEC.md` `I10`).
#[must_use]
pub fn compute_i10_summary(tcx: TyCtxt<'_>, include_mono: bool) -> I10Summary {
    if !include_mono {
        return I10Summary::default();
    }
    let mut instances_hasher = blake3::Hasher::new();
    let mut ownership_hasher = blake3::Hasher::new();
    let mut linkage_hasher = blake3::Hasher::new();
    let mut symbols_hasher = blake3::Hasher::new();

    let partitions = tcx.collect_and_partition_mono_items(());
    let mut cgus: Vec<_> = partitions.codegen_units.iter().collect();
    cgus.sort_by(|a, b| a.name().as_str().cmp(b.name().as_str()));

    for cgu in cgus {
        let items = cgu.items_in_deterministic_order(tcx);
        for (item, data) in items {
            let sym_name = match item {
                MonoItem::Fn(instance) => tcx.symbol_name(instance).name.to_owned(),
                MonoItem::Static(def_id) => tcx
                    .symbol_name(ty::Instance::mono(tcx, def_id))
                    .name
                    .to_owned(),
                MonoItem::GlobalAsm(item_id) => format!(
                    "global_asm:{:?}",
                    tcx.def_path_hash(item_id.owner_id.to_def_id())
                ),
            };
            hash_field(&mut instances_hasher, &sym_name);
            hash_field(&mut ownership_hasher, cgu.name().as_str());
            hash_field(&mut ownership_hasher, &sym_name);
            let link_desc = format!("{:?}:{:?}", data.linkage, data.visibility);
            hash_field(&mut linkage_hasher, &sym_name);
            hash_field(&mut linkage_hasher, &link_desc);
            hash_field(&mut symbols_hasher, &sym_name);
        }
    }

    let mut exported_names: Vec<String> = tcx
        .exported_non_generic_symbols(LOCAL_CRATE)
        .iter()
        .chain(tcx.exported_generic_symbols(LOCAL_CRATE).iter())
        .map(|(sym, info)| format!("{sym:?}:{info:?}"))
        .collect();
    exported_names.sort();
    for entry in exported_names {
        hash_field(&mut symbols_hasher, &entry);
    }

    I10Summary {
        instances_hash: finalize_hash(&instances_hasher),
        ownership_hash: finalize_hash(&ownership_hasher),
        linkage_hash: finalize_hash(&linkage_hasher),
        symbols_hash: finalize_hash(&symbols_hasher),
        companions_hash: SnapshotHash::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use crabinary::adapter::{
        AdapterResponse, CodegenPath, CompileUnitRequest, CompiledResponse, DevPolicyVersion,
        PassMask,
    };

    use super::*;
    use crate::compile::compile_unit;
    use crate::tests::{
        TEST_COMPILER_LOCK, TempTestDir, config_id, empty_str_list, saved_disk, str_list_view,
        unit_id,
    };

    #[test]
    fn raw_rmeta_svh_round_trip_and_invalid_input_rejection() {
        let tmp = TempTestDir::new("svh-raw");
        let raw_path = tmp.path().join("raw.rmeta");
        let mut raw = Vec::new();
        raw.extend_from_slice(METADATA_HEADER);
        raw.extend_from_slice(&[0_u8; 16]);
        let initial_svh = [0x11_u8; CRATE_HASH_LEN];
        raw.extend_from_slice(&initial_svh);
        fs::write(&raw_path, raw).unwrap();

        assert_eq!(read_rmeta_svh(&raw_path).unwrap(), initial_svh);
        let patched_svh = [0xAB_u8; CRATE_HASH_LEN];
        patch_rmeta_svh(&raw_path, patched_svh).unwrap();
        assert_eq!(read_rmeta_svh(&raw_path).unwrap(), patched_svh);

        let bad_path = tmp.path().join("bad.rmeta");
        fs::write(&bad_path, b"not-elf-or-rmeta").unwrap();
        assert!(matches!(
            read_rmeta_svh(&bad_path),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }

    fn compile_svh_probe(id: u8, src: &Path, out_dir: &Path) -> CompiledResponse {
        let mut args_buf = Vec::new();
        let args = str_list_view(
            &["--edition=2024", "--crate-type=rlib", "-Cdebuginfo=2"],
            &mut args_buf,
        );
        let resp = compile_unit(&CompileUnitRequest {
            unit_id: unit_id(id),
            config_id: config_id(1),
            snapshot: saved_disk(id),
            crate_name: "svh_demo",
            crate_root: &src.display().to_string(),
            out_dir: &out_dir.display().to_string(),
            emit_kind: "link,metadata",
            sysroot: None,
            codegen_path: CodegenPath::DevPolicy {
                version: DevPolicyVersion(1),
                passes: PassMask::ALL,
            },
            rustc_args: args,
            extern_rlibs: empty_str_list(),
            env_pairs: empty_str_list(),
            repack_svh: None,
            dev_queries: None,
            check_only: false,
        })
        .unwrap();
        let AdapterResponse::Compiled(compiled) = resp else {
            panic!("expected Compiled")
        };
        assert!(compiled.success, "stderr: {}", compiled.stderr);
        *compiled
    }

    #[test]
    fn i09_rejects_changed_trait_bounds_const_functions_and_opaque_layout_dependencies() {
        let _guard = TEST_COMPILER_LOCK.lock().unwrap();
        let tmp = TempTestDir::new("semantic-contracts");
        let path = tmp.path().join("src/lib.rs");
        let out = tmp.path().join("out");
        let compile = |text: &str| {
            tmp.write("src/lib.rs", text);
            compile_svh_probe(9, &path, &out).i09.combined_hash()
        };
        for (before, after) in [
            (
                "pub fn check<T: Send>(_: T) {}",
                "pub fn check<T: Sync>(_: T) {}",
            ),
            (
                "#[inline(never)] pub const fn size() -> usize { 3 }",
                "#[inline(never)] pub const fn size() -> usize { 5 }",
            ),
            (
                "struct Inner(u8); pub struct Handle(Inner);",
                "struct Inner(i8); pub struct Handle(Inner);",
            ),
            (
                "pub trait Rule { const N: u8; fn call(&self); }",
                "pub trait Rule { const N: u16; fn call(&self); }",
            ),
        ] {
            assert_ne!(compile(before), compile(after), "{before}");
        }
    }

    #[test]
    fn i09_negative_control_arc_to_rc_changes_auto_traits_and_private_body_preserves_i09() {
        let _guard = TEST_COMPILER_LOCK.lock().unwrap();
        let tmp = TempTestDir::new("svh-i09");
        let src_arc_v1 = tmp.write(
            "arc1/src/lib.rs",
            "pub struct Handle { inner: std::sync::Arc<u8> }\n#[inline(never)]\npub fn poke(h: &Handle) -> u8 { *h.inner }\n",
        );
        let out_arc_v1 = tmp.path().join("out_arc1");
        fs::create_dir_all(&out_arc_v1).unwrap();
        let c1 = compile_svh_probe(1, &src_arc_v1, &out_arc_v1);

        let src_arc_v2 = tmp.write(
            "arc2/src/lib.rs",
            "pub struct Handle { inner: std::sync::Arc<u8> }\n#[inline(never)]\npub fn poke(h: &Handle) -> u8 { h.inner.wrapping_add(1) }\n",
        );
        let out_arc_v2 = tmp.path().join("out_arc2");
        fs::create_dir_all(&out_arc_v2).unwrap();
        let c2 = compile_svh_probe(2, &src_arc_v2, &out_arc_v2);

        let src_rc = tmp.write(
            "rc/src/lib.rs",
            "pub struct Handle { inner: std::rc::Rc<u8> }\n#[inline(never)]\npub fn poke(h: &Handle) -> u8 { h.inner.wrapping_add(1) }\n",
        );
        let out_rc = tmp.path().join("out_rc");
        fs::create_dir_all(&out_rc).unwrap();
        let c3 = compile_svh_probe(3, &src_rc, &out_rc);

        assert_eq!(c1.i09.combined_hash(), c2.i09.combined_hash());
        assert_ne!(c1.i09.auto_traits_hash, c3.i09.auto_traits_hash);
        assert_ne!(c1.i09.combined_hash(), c3.i09.combined_hash());

        let rmeta_path = out_arc_v1.join("libsvh_demo.rmeta");
        let rlib_path = out_arc_v1.join("libsvh_demo.rlib");
        let svh_rmeta = read_rmeta_svh(&rmeta_path).unwrap();
        let svh_rlib = read_rlib_svh(&rlib_path).unwrap();
        assert_eq!(svh_rmeta, svh_rlib);
        assert_ne!(svh_rmeta, [0_u8; CRATE_HASH_LEN]);

        let custom = [0x5A_u8; CRATE_HASH_LEN];
        patch_rmeta_svh(&rmeta_path, custom).unwrap();
        patch_rlib_svh(&rlib_path, custom).unwrap();
        assert_eq!(read_rmeta_svh(&rmeta_path).unwrap(), custom);
        assert_eq!(read_rlib_svh(&rlib_path).unwrap(), custom);
    }
}
