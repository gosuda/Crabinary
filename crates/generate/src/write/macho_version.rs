use object::macho;

use super::RecordError;
use crate::record::{MachOTarget, MachOVersionCommand};

const HEADER64_SIZE: usize = 32;
const COMMAND64_SIZE: usize = 8;
const SEGMENT64_NSECTS: usize = 64;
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
    let shape = parse(&bytes)?;
    rewrite_version_min(&bytes, &shape, target)
}

fn parse(bytes: &[u8]) -> Result<Shape, RecordError> {
    let commands_end = parse_header(bytes)?;
    let mut shape = Shape::default();
    parse_commands(bytes, commands_end, &mut shape)?;
    if shape.build.is_none() {
        return Err(malformed());
    }
    Ok(shape)
}

fn parse_header(bytes: &[u8]) -> Result<usize, RecordError> {
    if bytes.len() < HEADER64_SIZE || read_u32(bytes, 0)? != macho::MH_MAGIC_64 {
        return Err(malformed());
    }
    let commands_size = usize::try_from(read_u32(bytes, 20)?).map_err(|_| malformed())?;
    HEADER64_SIZE
        .checked_add(commands_size)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(malformed)
}

fn parse_commands(bytes: &[u8], commands_end: usize, shape: &mut Shape) -> Result<(), RecordError> {
    let command_count = read_u32(bytes, 16)?;
    let mut offset = HEADER64_SIZE;
    for _ in 0..command_count {
        let size = command_size(bytes, offset, commands_end)?;
        parse_command(bytes, offset, size, shape)?;
        offset = offset.checked_add(size).ok_or_else(malformed)?;
    }
    if offset != commands_end {
        return Err(malformed());
    }
    Ok(())
}

fn command_size(bytes: &[u8], offset: usize, commands_end: usize) -> Result<usize, RecordError> {
    let size = usize::try_from(read_u32(bytes, offset + 4)?).map_err(|_| malformed())?;
    if size < COMMAND64_SIZE {
        return Err(malformed());
    }
    offset
        .checked_add(size)
        .filter(|end| *end <= commands_end)
        .ok_or_else(malformed)?;
    Ok(size)
}

fn parse_command(
    bytes: &[u8],
    offset: usize,
    size: usize,
    shape: &mut Shape,
) -> Result<(), RecordError> {
    let end = offset.checked_add(size).ok_or_else(malformed)?;
    parse_command_kind(read_u32(bytes, offset)?, bytes, offset, size, end, shape)
}

fn parse_command_kind(
    command: u32,
    bytes: &[u8],
    offset: usize,
    size: usize,
    end: usize,
    shape: &mut Shape,
) -> Result<(), RecordError> {
    if command == macho::LC_SEGMENT_64.0 {
        return parse_segment(bytes, offset, end, shape);
    }
    if command == macho::LC_BUILD_VERSION.0 {
        return parse_build_version(bytes, offset, size, shape);
    }
    if command == macho::LC_SYMTAB.0 {
        return set_once(&mut shape.symtab, offset);
    }
    if command == macho::LC_DYSYMTAB.0 {
        return set_once(&mut shape.dysymtab, offset);
    }
    Ok(())
}

fn parse_build_version(
    bytes: &[u8],
    offset: usize,
    size: usize,
    shape: &mut Shape,
) -> Result<(), RecordError> {
    if size != BUILD_VERSION_SIZE || read_u32(bytes, offset + 20)? != 0 {
        return Err(malformed());
    }
    set_once(&mut shape.build, offset)
}

fn set_once(slot: &mut Option<usize>, offset: usize) -> Result<(), RecordError> {
    if slot.replace(offset).is_some() {
        return Err(malformed());
    }
    Ok(())
}

fn parse_segment(
    bytes: &[u8],
    offset: usize,
    end: usize,
    shape: &mut Shape,
) -> Result<(), RecordError> {
    if shape.segment.replace(offset).is_some() {
        return Err(malformed());
    }
    let count =
        usize::try_from(read_u32(bytes, offset + SEGMENT64_NSECTS)?).map_err(|_| malformed())?;
    for index in 0..count {
        let section = offset
            .checked_add(SEGMENT64_SECTIONS)
            .and_then(|start| {
                index
                    .checked_mul(SECTION64_SIZE)
                    .and_then(|size| start.checked_add(size))
            })
            .filter(|section| section.saturating_add(SECTION64_SIZE) <= end)
            .ok_or_else(malformed)?;
        shape.sections.push(section);
    }
    Ok(())
}

fn rewrite_version_min(
    bytes: &[u8],
    shape: &Shape,
    target: MachOTarget,
) -> Result<Vec<u8>, RecordError> {
    let build = shape.build.ok_or_else(malformed)?;
    let command = match target.command() {
        MachOVersionCommand::MinMacOS => macho::LC_VERSION_MIN_MACOSX.0,
        MachOVersionCommand::MinIOS => macho::LC_VERSION_MIN_IPHONEOS.0,
        MachOVersionCommand::Build => return Err(malformed()),
    };
    let mut output = Vec::with_capacity(bytes.len() - DELTA as usize);
    output.extend_from_slice(&bytes[..build]);
    output.resize(output.len() + VERSION_MIN_SIZE, 0);
    output.extend_from_slice(&bytes[build + BUILD_VERSION_SIZE..]);
    put_u32(&mut output, build, command)?;
    put_u32(&mut output, build + 4, VERSION_MIN_SIZE_U32)?;
    put_u32(&mut output, build + 8, target.minos().0)?;
    shift_offsets(&mut output, shape, build)?;
    object::read::macho::MachOFile64::<object::Endianness>::parse(output.as_slice())
        .map_err(|_| malformed())?;
    Ok(output)
}

fn shift_offsets(output: &mut [u8], shape: &Shape, build: usize) -> Result<(), RecordError> {
    sub_u32(output, 20)?;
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
