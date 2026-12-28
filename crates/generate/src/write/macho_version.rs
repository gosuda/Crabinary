use object::macho;
use object::read::macho::{LoadCommandData, LoadCommandVariant};

use super::RecordError;
use crate::record::{MachOTarget, MachOVersionCommand};

type MachOObject<'data> = object::read::macho::MachOFile64<'data, object::Endianness>;

const HEADER_COMMANDS_SIZE: usize = 20;
const SECTION64_OFFSET: usize = 48;
const SECTION64_RELOFFSET: usize = 56;
const SECTION64_SIZE: usize = 80;
const SEGMENT64_SECTIONS: usize = 72;
const SEGMENT64_FILEOFF: usize = 40;
const SYMTAB_SYMOFF: usize = 8;
const SYMTAB_STROFF: usize = 16;
const BUILD_VERSION_SIZE: usize = 24;
const VERSION_MIN_SIZE_U32: u32 = 16;
const VERSION_MIN_SIZE: usize = VERSION_MIN_SIZE_U32 as usize;
const DELTA: u32 = 8;
const DYSYMTAB_FILE_OFFSETS: [usize; 6] = [32, 40, 48, 56, 64, 72];

#[derive(Default)]
struct Shape {
    build: Option<usize>,
    segment: Option<usize>,
    symtab: Option<usize>,
    dysymtab: Option<usize>,
    sections: Vec<usize>,
}

pub(super) fn rewrite(bytes: Vec<u8>, target: MachOTarget) -> Result<Vec<u8>, RecordError> {
    if target.command() == MachOVersionCommand::Build {
        return Ok(bytes);
    }
    let shape = shape(&bytes)?;
    rewrite_version_min(&bytes, &shape, target)
}

fn shape(bytes: &[u8]) -> Result<Shape, RecordError> {
    let file = MachOObject::parse(bytes).map_err(|_| malformed())?;
    let mut shape = Shape::default();
    collect_shape(&file, &mut shape)?;
    if shape.build.is_none() {
        return Err(malformed());
    }
    Ok(shape)
}

fn collect_shape(file: &MachOObject<'_>, shape: &mut Shape) -> Result<(), RecordError> {
    let mut commands = file.macho_load_commands().map_err(|_| malformed())?;
    while let Some(command) = commands.next().map_err(|_| malformed())? {
        command_shape(&command, file.endian(), shape)?;
    }
    Ok(())
}

fn command_shape(
    command: &LoadCommandData<'_, object::Endianness>,
    endian: object::Endianness,
    shape: &mut Shape,
) -> Result<(), RecordError> {
    let offset = usize::try_from(command.offset()).map_err(|_| malformed())?;
    match command.variant().map_err(|_| malformed())? {
        LoadCommandVariant::Segment64(segment, _) => {
            set_once(&mut shape.segment, offset)?;
            parse_sections(shape, offset, segment.nsects.get(endian))
        }
        LoadCommandVariant::BuildVersion(..) if command.cmdsize() == 24 => {
            set_once(&mut shape.build, offset)
        }
        LoadCommandVariant::BuildVersion(..) => Err(malformed()),
        LoadCommandVariant::Symtab(_) => set_once(&mut shape.symtab, offset),
        LoadCommandVariant::Dysymtab(_) => set_once(&mut shape.dysymtab, offset),
        _ => Ok(()),
    }
}

fn parse_sections(shape: &mut Shape, segment: usize, count: u32) -> Result<(), RecordError> {
    for index in 0..count {
        let index = usize::try_from(index).map_err(|_| malformed())?;
        let section = index
            .checked_mul(SECTION64_SIZE)
            .and_then(|size| segment.checked_add(SEGMENT64_SECTIONS + size))
            .ok_or_else(malformed)?;
        shape.sections.push(section);
    }
    Ok(())
}

fn set_once(slot: &mut Option<usize>, offset: usize) -> Result<(), RecordError> {
    if slot.replace(offset).is_some() {
        return Err(malformed());
    }
    Ok(())
}

fn rewrite_version_min(
    bytes: &[u8],
    shape: &Shape,
    target: MachOTarget,
) -> Result<Vec<u8>, RecordError> {
    let build = shape.build.ok_or_else(malformed)?;
    let command = legacy_command(target)?;
    let build_end = build
        .checked_add(BUILD_VERSION_SIZE)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(malformed)?;
    let mut output = Vec::with_capacity(bytes.len() - DELTA as usize);
    output.extend_from_slice(&bytes[..build]);
    output.resize(output.len() + VERSION_MIN_SIZE, 0);
    output.extend_from_slice(&bytes[build_end..]);
    put_u32(&mut output, build, command)?;
    put_u32(&mut output, build + 4, VERSION_MIN_SIZE_U32)?;
    put_u32(&mut output, build + 8, target.minos().0)?;
    shift_offsets(&mut output, shape, build)?;
    MachOObject::parse(output.as_slice()).map_err(|_| malformed())?;
    Ok(output)
}

fn legacy_command(target: MachOTarget) -> Result<u32, RecordError> {
    match target.command() {
        MachOVersionCommand::MinMacOS => Ok(macho::LC_VERSION_MIN_MACOSX.0),
        MachOVersionCommand::MinIOS => Ok(macho::LC_VERSION_MIN_IPHONEOS.0),
        MachOVersionCommand::Build => Err(malformed()),
    }
}

fn shift_offsets(output: &mut [u8], shape: &Shape, build: usize) -> Result<(), RecordError> {
    sub_u32(output, HEADER_COMMANDS_SIZE)?;
    let segment = shifted(shape.segment.ok_or_else(malformed)?, build);
    sub_u64(output, segment + SEGMENT64_FILEOFF)?;
    shift_sections(output, shape, build)?;
    shift_symtab(output, shape.symtab, build)?;
    shift_dysymtab(output, shape.dysymtab, build)
}

fn shift_sections(output: &mut [u8], shape: &Shape, build: usize) -> Result<(), RecordError> {
    for section in &shape.sections {
        let section = shifted(*section, build);
        sub_u32(output, section + SECTION64_OFFSET)?;
        sub_u32(output, section + SECTION64_RELOFFSET)?;
    }
    Ok(())
}

fn shift_symtab(output: &mut [u8], symtab: Option<usize>, build: usize) -> Result<(), RecordError> {
    let Some(symtab) = symtab else {
        return Ok(());
    };
    let symtab = shifted(symtab, build);
    sub_u32(output, symtab + SYMTAB_SYMOFF)?;
    sub_u32(output, symtab + SYMTAB_STROFF)
}

fn shift_dysymtab(
    output: &mut [u8],
    dysymtab: Option<usize>,
    build: usize,
) -> Result<(), RecordError> {
    let Some(dysymtab) = dysymtab else {
        return Ok(());
    };
    let dysymtab = shifted(dysymtab, build);
    for field in DYSYMTAB_FILE_OFFSETS {
        sub_u32(output, dysymtab + field)?;
    }
    Ok(())
}

fn shifted(position: usize, build: usize) -> usize {
    if position > build {
        position - DELTA as usize
    } else {
        position
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, RecordError> {
    let bytes = bytes
        .get(offset..offset.saturating_add(4))
        .filter(|bytes| bytes.len() == 4)
        .ok_or_else(malformed)?;
    Ok(u32::from_le_bytes(
        bytes.try_into().map_err(|_| malformed())?,
    ))
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), RecordError> {
    let target = bytes
        .get_mut(offset..offset.saturating_add(4))
        .filter(|bytes| bytes.len() == 4)
        .ok_or_else(malformed)?;
    target.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn sub_u32(bytes: &mut [u8], offset: usize) -> Result<(), RecordError> {
    let value = read_u32(bytes, offset)?;
    if value == 0 {
        return Ok(());
    }
    put_u32(
        bytes,
        offset,
        value.checked_sub(DELTA).ok_or_else(malformed)?,
    )
}

fn sub_u64(bytes: &mut [u8], offset: usize) -> Result<(), RecordError> {
    let raw = bytes
        .get(offset..offset.saturating_add(8))
        .filter(|bytes| bytes.len() == 8)
        .ok_or_else(malformed)?;
    let value = u64::from_le_bytes(raw.try_into().map_err(|_| malformed())?);
    if value == 0 {
        return Ok(());
    }
    let value = value.checked_sub(u64::from(DELTA)).ok_or_else(malformed)?;
    let target = bytes
        .get_mut(offset..offset.saturating_add(8))
        .filter(|bytes| bytes.len() == 8)
        .ok_or_else(malformed)?;
    target.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn malformed() -> RecordError {
    RecordError::MalformedMachO
}
