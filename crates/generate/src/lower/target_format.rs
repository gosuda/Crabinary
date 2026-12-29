//! Target triple parsing and object-format selection.

use instance::body::Body;
use object::Architecture as ObjectArchitecture;
use target_lexicon::{
    Aarch64Architecture, Architecture, BinaryFormat, Environment, OperatingSystem, PointerWidth,
    Triple,
};

use super::{Lowered, apple, unsupported};
use crate::record::ObjectFormat;

pub(super) struct CompilationTarget {
    pub triple: Triple,
    pub format: ObjectFormat,
}

impl CompilationTarget {
    pub(super) fn is_windows_x86_64(&self) -> bool {
        self.triple.binary_format == BinaryFormat::Coff
            && self.triple.architecture == Architecture::X86_64
    }

    pub(super) fn supports_unwind(&self) -> bool {
        if self.triple.binary_format != BinaryFormat::Elf
            || self.triple.operating_system != OperatingSystem::Linux
        {
            return false;
        }
        match self.triple.architecture {
            Architecture::X86_64 => self.triple.environment != Environment::Android,
            Architecture::Aarch64(_) => true,
            _ => false,
        }
    }
}

pub(super) fn compilation_target(body: &Body) -> Lowered<CompilationTarget> {
    let (triple, format) = parse_triple_format(&body.target.triple)?;
    Ok(CompilationTarget { triple, format })
}

pub(crate) fn format_for_triple(triple_text: &str) -> Lowered<ObjectFormat> {
    parse_triple_format(triple_text).map(|(_, format)| format)
}

fn parse_triple_format(triple_text: &str) -> Lowered<(Triple, ObjectFormat)> {
    let triple = triple_text.parse::<Triple>().map_err(|_| unsupported())?;
    if triple.pointer_width() != Ok(PointerWidth::U64) {
        return Err(unsupported());
    }
    let aarch64 = matches!(
        triple.architecture,
        Architecture::Aarch64(Aarch64Architecture::Aarch64)
    );
    let format = object_format(&triple, aarch64)?;
    Ok((triple, format))
}

fn object_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    match triple.binary_format {
        BinaryFormat::Elf => elf_format(triple, aarch64),
        BinaryFormat::Macho => macho_object_format(triple, aarch64),
        BinaryFormat::Coff => coff_format(triple, aarch64),
        _ => Err(unsupported()),
    }
}

fn elf_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    if triple.architecture == Architecture::X86_64 {
        return Ok(ObjectFormat::ELF_X86_64);
    }
    if aarch64 {
        return Ok(ObjectFormat::ELF_AARCH64);
    }
    Err(unsupported())
}

fn macho_object_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    let architecture = if triple.architecture == Architecture::X86_64 {
        ObjectArchitecture::X86_64
    } else if aarch64 {
        ObjectArchitecture::Aarch64
    } else {
        return Err(unsupported());
    };
    macho_format(architecture, triple)
}

fn coff_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    match (triple.architecture, aarch64) {
        (Architecture::X86_64, _) => Ok(ObjectFormat::COFF_X86_64),
        (_, true) => Ok(ObjectFormat::COFF_AARCH64),
        _ => Err(unsupported()),
    }
}

fn macho_format(architecture: ObjectArchitecture, triple: &Triple) -> Lowered<ObjectFormat> {
    let target = apple::target(triple).ok_or_else(unsupported)?;
    Ok(ObjectFormat::macho(architecture, target))
}
