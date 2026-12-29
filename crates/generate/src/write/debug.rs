//! Target-specific relocation flag translation and DWARF debug section helpers.

use object::write::{
    Object, RelocationEncoding, RelocationFlags, RelocationKind, SectionId, SymbolId,
};
use object::{Architecture, BinaryFormat, elf, macho, pe};

use super::RecordError;
use crate::record::{ObjectFormat, RelocKind, SectionKind};

pub(super) fn macho_debug_section_name(name: &str) -> Result<(Vec<u8>, Vec<u8>), RecordError> {
    let rest = name
        .strip_prefix('.')
        .filter(|stem| !stem.is_empty() && stem.len() <= 14)
        .ok_or(RecordError::UnsupportedSection(SectionKind::Debug))?;
    Ok((b"__DWARF".to_vec(), format!("__{rest}").into_bytes()))
}

pub(super) fn object_reloc_flags(
    kind: RelocKind,
    format: ObjectFormat,
) -> Result<RelocationFlags, RecordError> {
    if kind == RelocKind::SecRel4 {
        return sec_rel4_flags(format);
    }
    if kind == RelocKind::X86ElfTlsGd {
        return x86_elf_tls_gd_flags(format);
    }
    if kind == RelocKind::MachOX86_64Tlv {
        return macho_x86_64_tlv_flags(format);
    }
    if matches!(
        kind,
        RelocKind::MachOAarch64TlsAdrPage21 | RelocKind::MachOAarch64TlsAdrPageOff12
    ) {
        return macho_aarch64_tlv_flags(kind, format);
    }
    if let Some(r_type) = aarch64_tlsdesc_type(kind) {
        return aarch64_tlsdesc_flags(kind, r_type, format);
    }
    if let Some(flags) = generic_reloc_flags(kind) {
        return Ok(flags);
    }
    aarch64_got_reloc_flags(kind, format)
}

fn macho_x86_64_tlv_flags(format: ObjectFormat) -> Result<RelocationFlags, RecordError> {
    if format.binary_format() == object::BinaryFormat::MachO
        && format.architecture() == object::Architecture::X86_64
    {
        Ok(RelocationFlags::MachO {
            r_type: object::macho::X86_64_RELOC_TLV,
            r_pcrel: true,
            r_length: 2,
        })
    } else {
        Err(RecordError::UnsupportedRelocation(
            RelocKind::MachOX86_64Tlv,
        ))
    }
}

fn macho_aarch64_tlv_flags(
    kind: RelocKind,
    format: ObjectFormat,
) -> Result<RelocationFlags, RecordError> {
    if format.binary_format() == object::BinaryFormat::MachO
        && format.architecture() == object::Architecture::Aarch64
    {
        let (r_type, r_pcrel) = match kind {
            RelocKind::MachOAarch64TlsAdrPage21 => {
                (object::macho::ARM64_RELOC_TLVP_LOAD_PAGE21, true)
            }
            RelocKind::MachOAarch64TlsAdrPageOff12 => {
                (object::macho::ARM64_RELOC_TLVP_LOAD_PAGEOFF12, false)
            }
            _ => return Err(RecordError::UnsupportedRelocation(kind)),
        };
        Ok(RelocationFlags::MachO {
            r_type,
            r_pcrel,
            r_length: 2,
        })
    } else {
        Err(RecordError::UnsupportedRelocation(kind))
    }
}

fn aarch64_tlsdesc_type(kind: RelocKind) -> Option<elf::RelocationType> {
    Some(match kind {
        RelocKind::Aarch64TlsDescAdrPage21 => elf::R_AARCH64_TLSDESC_ADR_PAGE21,
        RelocKind::Aarch64TlsDescLd64Lo12 => elf::R_AARCH64_TLSDESC_LD64_LO12,
        RelocKind::Aarch64TlsDescAddLo12 => elf::R_AARCH64_TLSDESC_ADD_LO12,
        RelocKind::Aarch64TlsDescCall => elf::R_AARCH64_TLSDESC_CALL,
        _ => return None,
    })
}

fn aarch64_tlsdesc_flags(
    kind: RelocKind,
    r_type: elf::RelocationType,
    format: ObjectFormat,
) -> Result<RelocationFlags, RecordError> {
    if format == ObjectFormat::ELF_AARCH64 {
        Ok(RelocationFlags::Elf { r_type })
    } else {
        Err(RecordError::UnsupportedRelocation(kind))
    }
}

fn x86_elf_tls_gd_flags(format: ObjectFormat) -> Result<RelocationFlags, RecordError> {
    if format == ObjectFormat::ELF_X86_64 {
        Ok(RelocationFlags::Elf {
            r_type: elf::R_X86_64_TLSGD,
        })
    } else {
        Err(RecordError::UnsupportedRelocation(RelocKind::X86ElfTlsGd))
    }
}

fn sec_rel4_flags(format: ObjectFormat) -> Result<RelocationFlags, RecordError> {
    let kind = match format.binary_format() {
        BinaryFormat::Elf => RelocationKind::Absolute,
        BinaryFormat::Coff => RelocationKind::SectionOffset,
        _ => return Err(RecordError::UnsupportedRelocation(RelocKind::SecRel4)),
    };
    Ok(RelocationFlags::Generic {
        kind,
        encoding: RelocationEncoding::Generic,
        size: 32,
    })
}

fn generic_reloc_flags(kind: RelocKind) -> Option<RelocationFlags> {
    let generic = |kind: RelocationKind, encoding, size| RelocationFlags::Generic {
        kind,
        encoding,
        size,
    };
    Some(match kind {
        RelocKind::Abs4 => generic(RelocationKind::Absolute, RelocationEncoding::Generic, 32),
        RelocKind::Abs8 => generic(RelocationKind::Absolute, RelocationEncoding::Generic, 64),
        RelocKind::PcRel4 => generic(RelocationKind::Relative, RelocationEncoding::Generic, 32),
        RelocKind::PcRel8 => generic(RelocationKind::Relative, RelocationEncoding::Generic, 64),
        RelocKind::GotPcRel4 => {
            generic(RelocationKind::GotRelative, RelocationEncoding::Generic, 32)
        }
        RelocKind::Aarch64Call => generic(
            RelocationKind::Relative,
            RelocationEncoding::AArch64Call,
            26,
        ),
        RelocKind::CallPcRel4 => {
            generic(RelocationKind::Relative, RelocationEncoding::X86Branch, 32)
        }
        RelocKind::CallPltPcRel4 => generic(
            RelocationKind::PltRelative,
            RelocationEncoding::X86Branch,
            32,
        ),
        RelocKind::SecRel4
        | RelocKind::Aarch64AdrGotPage21
        | RelocKind::Aarch64Ld64GotLo12Nc
        | RelocKind::X86ElfTlsGd
        | RelocKind::Aarch64TlsDescAdrPage21
        | RelocKind::Aarch64TlsDescLd64Lo12
        | RelocKind::Aarch64TlsDescAddLo12
        | RelocKind::Aarch64TlsDescCall
        | RelocKind::MachOX86_64Tlv
        | RelocKind::MachOAarch64TlsAdrPage21
        | RelocKind::MachOAarch64TlsAdrPageOff12 => return None,
    })
}

fn aarch64_got_reloc_flags(
    kind: RelocKind,
    format: ObjectFormat,
) -> Result<RelocationFlags, RecordError> {
    match (kind, format.binary_format()) {
        (RelocKind::Aarch64AdrGotPage21, BinaryFormat::Elf) => Ok(RelocationFlags::Elf {
            r_type: elf::R_AARCH64_ADR_GOT_PAGE,
        }),
        (RelocKind::Aarch64Ld64GotLo12Nc, BinaryFormat::Elf) => Ok(RelocationFlags::Elf {
            r_type: elf::R_AARCH64_LD64_GOT_LO12_NC,
        }),
        (RelocKind::Aarch64AdrGotPage21, BinaryFormat::MachO) => Ok(RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_GOT_LOAD_PAGE21,
            r_pcrel: true,
            r_length: 2,
        }),
        (RelocKind::Aarch64Ld64GotLo12Nc, BinaryFormat::MachO) => Ok(RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
            r_pcrel: false,
            r_length: 2,
        }),
        (RelocKind::Aarch64AdrGotPage21, BinaryFormat::Coff)
            if format.architecture() == Architecture::Aarch64 =>
        {
            Ok(RelocationFlags::Coff {
                typ: pe::IMAGE_REL_ARM64_PAGEBASE_REL21,
            })
        }
        (RelocKind::Aarch64Ld64GotLo12Nc, BinaryFormat::Coff)
            if format.architecture() == Architecture::Aarch64 =>
        {
            Ok(RelocationFlags::Coff {
                typ: pe::IMAGE_REL_ARM64_PAGEOFFSET_12L,
            })
        }
        _ => Err(RecordError::UnsupportedRelocation(kind)),
    }
}

pub(super) fn apply_macho_sec_rel4(
    object: &mut Object<'static>,
    section: SectionId,
    offset: u64,
    symbol: SymbolId,
    addend: i64,
) -> Result<(), RecordError> {
    let sym = object.symbol(symbol);
    if sym.is_undefined() {
        return Err(RecordError::UnsupportedRelocation(RelocKind::SecRel4));
    }
    let resolved = i128::from(sym.value) + i128::from(addend);
    let encoded = u32::try_from(resolved)
        .map_err(|_| RecordError::UnsupportedRelocation(RelocKind::SecRel4))?;
    let start = usize::try_from(offset)
        .map_err(|_| RecordError::UnsupportedRelocation(RelocKind::SecRel4))?;
    let end = start
        .checked_add(4)
        .ok_or(RecordError::UnsupportedRelocation(RelocKind::SecRel4))?;
    let slice = object
        .section_mut(section)
        .data_mut()
        .get_mut(start..end)
        .ok_or(RecordError::UnsupportedRelocation(RelocKind::SecRel4))?;
    slice.copy_from_slice(&encoded.to_le_bytes());
    Ok(())
}
