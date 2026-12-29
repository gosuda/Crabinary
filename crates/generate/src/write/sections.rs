use object::write::{Object, SectionFlags, SectionId, SectionKind as ObjectSectionKind};
use object::{Architecture, BinaryFormat, elf, macho};

use super::super::record::{ObjectFormat, SectionKind, SectionRecord, macho_section};
use super::{RecordError, debug};

pub(super) fn add_sections(
    object: &mut Object<'static>,
    format: ObjectFormat,
    records: &[SectionRecord],
) -> Result<Vec<SectionId>, RecordError> {
    let mut sections = Vec::with_capacity(records.len());
    for section in records {
        validate_section_format(format, section.kind)?;
        let (segment, name) = object_section_name(format, section)?;
        let id = object.add_section(segment, name, write_section_kind(format, section.kind));
        apply_macho_custom_section_flags(object, id, format, section);
        if format.binary_format() == BinaryFormat::Elf {
            *object.section_flags_mut(id) = object_section_flags(format, section.kind);
        }
        append_section_bytes(object, id, section, section_bytes(format, section))?;
        sections.push(id);
    }
    Ok(sections)
}

fn is_macho_custom_code_or_data_kind(kind: SectionKind) -> bool {
    matches!(
        kind,
        SectionKind::Text
            | SectionKind::ReadOnlyData
            | SectionKind::ReadOnlyDataWithRel
            | SectionKind::Data
    )
}

fn supports_macho_custom_kind(
    names: &macho_section::MachOSectionName<'_>,
    kind: SectionKind,
) -> bool {
    is_macho_custom_code_or_data_kind(kind)
        || (names.explicit_flags().is_none()
            && macho_section::implied_flags(names.segment, names.section).is_none())
}

fn apply_macho_custom_section_flags(
    object: &mut Object<'static>,
    id: SectionId,
    format: ObjectFormat,
    section: &SectionRecord,
) {
    if format.binary_format() != BinaryFormat::MachO
        || !is_macho_custom_code_or_data_kind(section.kind)
    {
        return;
    }
    let Some(names) = macho_section::parse(&section.name) else {
        return;
    };
    let base = names
        .explicit_flags()
        .or_else(|| macho_section::implied_flags(names.segment, names.section))
        .unwrap_or_else(|| macho::S_REGULAR.into());
    let flags = if section.kind == SectionKind::Text {
        base | macho::S_ATTR_SOME_INSTRUCTIONS
    } else {
        base
    };
    *object.section_flags_mut(id) = SectionFlags::MachO {
        flags,
        reserved2: 0,
    };
}

fn write_section_kind(format: ObjectFormat, kind: SectionKind) -> ObjectSectionKind {
    if format.binary_format() == BinaryFormat::Coff && kind == SectionKind::Tls {
        ObjectSectionKind::Data
    } else {
        object_section_kind(kind)
    }
}

fn section_bytes(format: ObjectFormat, section: &SectionRecord) -> &[u8] {
    if format.binary_format() == BinaryFormat::MachO && section.bytes.is_empty() {
        &[0][..]
    } else {
        section.bytes.as_slice()
    }
}

fn append_section_bytes(
    object: &mut Object<'static>,
    id: SectionId,
    section: &SectionRecord,
    bytes: &[u8],
) -> Result<(), RecordError> {
    if matches!(
        section.kind,
        SectionKind::UninitializedData | SectionKind::UninitializedTls
    ) {
        let size =
            u64::try_from(bytes.len()).map_err(|_| RecordError::SectionTooLarge(bytes.len()))?;
        object.append_section_bss(id, size, section.align.max(1));
    } else {
        object.append_section_data(id, bytes, section.align.max(1));
    }
    Ok(())
}

fn object_section_name(
    format: ObjectFormat,
    section: &SectionRecord,
) -> Result<(Vec<u8>, Vec<u8>), RecordError> {
    if format.binary_format() != BinaryFormat::MachO {
        return Ok((Vec::new(), section.name.as_bytes().to_vec()));
    }
    if section.kind == SectionKind::Debug {
        return debug::macho_debug_section_name(&section.name);
    }
    if section.name.contains(',') {
        return custom_macho_section_name(section);
    }
    if let Some(names) = macho_data_section_name(section) {
        return Ok((names.0.to_vec(), names.1.to_vec()));
    }
    let names = match section.kind {
        SectionKind::Text => (&b"__TEXT"[..], &b"__text"[..]),
        SectionKind::ReadOnlyData => (&b"__TEXT"[..], &b"__const"[..]),
        SectionKind::ReadOnlyDataWithRel => (&b"__DATA"[..], &b"__const"[..]),
        _ => return Err(RecordError::UnsupportedSection(section.kind)),
    };
    Ok((names.0.to_vec(), names.1.to_vec()))
}

fn custom_macho_section_name(section: &SectionRecord) -> Result<(Vec<u8>, Vec<u8>), RecordError> {
    let Some(names) = macho_section::parse(&section.name) else {
        return Err(RecordError::UnsupportedSection(section.kind));
    };
    if !supports_macho_custom_kind(&names, section.kind) {
        return Err(RecordError::UnsupportedSection(section.kind));
    }
    Ok((
        names.segment.as_bytes().to_vec(),
        names.section.as_bytes().to_vec(),
    ))
}

fn macho_data_section_name(section: &SectionRecord) -> Option<(&'static [u8], &'static [u8])> {
    let names = match section.kind {
        SectionKind::Data => (&b"__DATA"[..], &b"__data"[..]),
        SectionKind::Tls => (&b"__DATA"[..], &b"__thread_data"[..]),
        SectionKind::UninitializedTls => (&b"__DATA"[..], &b"__thread_bss"[..]),
        SectionKind::UninitializedData if section.name == ".common" => {
            (&b"__DATA"[..], &b"__common"[..])
        }
        SectionKind::UninitializedData => (&b"__DATA"[..], &b"__bss"[..]),
        _ => return None,
    };
    Some(names)
}

fn validate_section_format(format: ObjectFormat, kind: SectionKind) -> Result<(), RecordError> {
    if matches!(kind, SectionKind::Tls | SectionKind::UninitializedTls)
        && (!format.supports_tls()
            || (kind == SectionKind::UninitializedTls
                && format.binary_format() == BinaryFormat::Coff))
    {
        return Err(RecordError::UnsupportedSection(kind));
    }
    Ok(())
}

fn object_section_kind(kind: SectionKind) -> ObjectSectionKind {
    match kind {
        SectionKind::Text => ObjectSectionKind::Text,
        SectionKind::ReadOnlyData => ObjectSectionKind::ReadOnlyData,
        SectionKind::Debug => ObjectSectionKind::Debug,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Unwind => {
            ObjectSectionKind::ReadOnlyDataWithRel
        }
        SectionKind::Data => ObjectSectionKind::Data,
        SectionKind::UninitializedData => ObjectSectionKind::UninitializedData,
        SectionKind::Tls => ObjectSectionKind::Tls,
        SectionKind::UninitializedTls => ObjectSectionKind::UninitializedTls,
        SectionKind::Linker => ObjectSectionKind::Linker,
    }
}

fn object_section_flags(format: ObjectFormat, kind: SectionKind) -> SectionFlags {
    let writable = elf::SHF_ALLOC | elf::SHF_WRITE;
    let sh_flags = match kind {
        SectionKind::Text => elf::SHF_ALLOC | elf::SHF_EXECINSTR,
        SectionKind::ReadOnlyData | SectionKind::Unwind => elf::SHF_ALLOC,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Data | SectionKind::UninitializedData => {
            writable
        }
        SectionKind::Tls | SectionKind::UninitializedTls => writable | elf::SHF_TLS,
        SectionKind::Debug | SectionKind::Linker => elf::SectionFlags(0),
    };
    let sh_type = match kind {
        SectionKind::UninitializedData | SectionKind::UninitializedTls => elf::SHT_NOBITS,
        SectionKind::Unwind if format.architecture() == Architecture::X86_64 => {
            elf::SHT_X86_64_UNWIND
        }
        _ => elf::SHT_PROGBITS,
    };
    SectionFlags::Elf { sh_type, sh_flags }
}
