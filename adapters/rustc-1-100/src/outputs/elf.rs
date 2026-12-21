//! Native Linux x86-64 images are inspected through the descriptor used for hashing.

use std::fs::File;
use std::io::{self, Write};
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

use rustc_structures::CrateType;
use rustix::fs::{Access, AtFlags, CWD, accessat};

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;

type Program = [u8; 56];

fn executable(file: &File) -> io::Result<bool> {
    let mut path = [0; 32];
    let mut tail = path.as_mut_slice();
    write!(tail, "/proc/self/fd/{}", file.as_raw_fd())?;
    let unused = tail.len();
    let descriptor = &path[..path.len() - unused];
    match accessat(CWD, descriptor, Access::EXEC_OK, AtFlags::EACCESS) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::ACCESS) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn valid_native_image(file: &File, ty: CrateType) -> io::Result<bool> {
    if ty == CrateType::Executable && !executable(file)? {
        return Ok(false);
    }
    let len = file.metadata()?.len();
    if len < 64 {
        return Ok(false);
    }
    let mut header = [0; 64];
    file.read_exact_at(&mut header, 0)?;
    let start = word(&header, 32);
    let count = u16::from_le_bytes([header[56], header[57]]);
    let bytes = u64::from(count) * 56;
    if !header.starts_with(b"\x7fELF\x02\x01\x01")
        || header[18..20] != 62_u16.to_le_bytes()
        || header[20..24] != 1_u32.to_le_bytes()
        || header[52..54] != 64_u16.to_le_bytes()
        || header[54..56] != 56_u16.to_le_bytes()
        || start < 64
        || !(56..=65_536).contains(&bytes)
        || start.checked_add(bytes).is_none_or(|end| end > len)
        || !sections_fit(file, &header, len)?
    {
        return Ok(false);
    }
    let mut inline = [[0; 56]; 16];
    let mut overflow;
    let programs = if let Some(table) = inline.get_mut(..usize::from(count)) {
        table
    } else {
        overflow = vec![[0; 56]; usize::from(count)];
        &mut overflow[..]
    };
    file.read_exact_at(programs.as_flattened_mut(), start)?;
    if programs.iter().any(|program| {
        let size = word(program, 32);
        size != 0
            && word(program, 8)
                .checked_add(size)
                .is_none_or(|end| end > len)
    }) {
        return Ok(false);
    }
    matches_role(file, programs, &header, ty)
}

fn matches_role(
    file: &File,
    programs: &[Program],
    header: &[u8; 64],
    ty: CrateType,
) -> io::Result<bool> {
    let file_type = u16::from_le_bytes([header[16], header[17]]);
    let entry = (ty == CrateType::Executable).then(|| word(header, 24));
    let mut dynamic = None;
    let mut interpreter = false;
    for program in programs {
        let offset = word(program, 8);
        let size = word(program, 32);
        match kind(program) {
            PT_DYNAMIC => {
                let address = word(program, 16);
                let Some(end) = address.checked_add(size) else {
                    return Ok(false);
                };
                if size == 0 || size != word(program, 40) || dynamic.is_some() {
                    return Ok(false);
                }
                dynamic = Some((offset, address..end));
            }
            PT_INTERP => {
                if interpreter
                    || ty != CrateType::Executable
                    || !valid_interpreter(file, offset, size)?
                {
                    return Ok(false);
                }
                interpreter = true;
            }
            _ => {}
        }
    }
    if !loads_match(programs, entry, dynamic.as_ref()) {
        return Ok(false);
    }
    let Some((offset, span)) = dynamic else {
        return Ok(file_type == ET_EXEC && ty == CrateType::Executable && !interpreter);
    };
    let Some(pie) = dynamic_pie(file, offset, span.end - span.start)? else {
        return Ok(false);
    };
    Ok(match (file_type, ty) {
        (ET_DYN, CrateType::Executable) => pie || interpreter,
        (ET_EXEC, CrateType::Executable)
        | (
            ET_DYN,
            CrateType::Cdylib | CrateType::Dylib | CrateType::ProcMacro | CrateType::Sdylib,
        ) => !pie,
        _ => false,
    })
}

fn valid_interpreter(file: &File, offset: u64, size: u64) -> io::Result<bool> {
    let Ok(n @ 2..=4096) = usize::try_from(size) else {
        return Ok(false);
    };
    let mut path = [0; 4096];
    file.read_exact_at(&mut path[..n], offset)?;
    Ok(std::ffi::CStr::from_bytes_with_nul(&path[..n]).is_ok())
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(std::array::from_fn(|i| bytes[at + i]))
}

fn kind(program: &Program) -> u32 {
    u32::from_le_bytes([program[0], program[1], program[2], program[3]])
}

/// Each required virtual range must have exactly one file-backed mapping. Even a
/// partial overlap with a second load's zero-filled tail makes the mapping ambiguous.
fn loads_match(
    programs: &[Program],
    entry: Option<u64>,
    dynamic: Option<&(u64, Range<u64>)>,
) -> bool {
    let mut found_entry = false;
    let mut found_dynamic = false;
    for load in programs.iter().filter(|p| kind(p) == PT_LOAD) {
        let offset = word(load, 8);
        let address = word(load, 16);
        let size = word(load, 32);
        let memory = word(load, 40);
        let Some(end) = address.checked_add(memory) else {
            return false;
        };
        if size > memory || offset % 4096 != address % 4096 {
            return false;
        }
        if let Some(pc) = entry
            && (address..end).contains(&pc)
        {
            if found_entry || pc == 0 || load[4] & 1 == 0 || pc - address >= size {
                return false;
            }
            found_entry = true;
        }
        if let Some((expected, span)) = dynamic
            && memory != 0
            && span.start < end
            && address < span.end
        {
            if found_dynamic
                || span.start < address
                || span.end - address > size
                || offset.checked_add(span.start - address) != Some(*expected)
            {
                return false;
            }
            found_dynamic = true;
        }
    }
    found_entry == entry.is_some() && found_dynamic == dynamic.is_some()
}

fn sections_fit(file: &File, header: &[u8; 64], len: u64) -> io::Result<bool> {
    const SHT_NULL: u32 = 0;
    const SHT_NOBITS: u32 = 8;
    let mut start = word(header, 40);
    let mut count = u64::from(u16::from_le_bytes([header[60], header[61]]));
    if start == 0 {
        return Ok(count == 0);
    }
    if header[58..60] != 64_u16.to_le_bytes() || start < 64 || start > len - 64 {
        return Ok(false);
    }
    if count == 0 {
        let mut extended = [0; 8];
        file.read_exact_at(&mut extended, start + 32)?;
        count = u64::from_le_bytes(extended);
    }
    if count == 0 || count > (len - start) / 64 {
        return Ok(false);
    }
    let mut block = [0; 4096];
    let mut remaining = count * 64;
    while remaining > 0 {
        let n = usize::try_from(remaining).map_or(block.len(), |left| left.min(block.len()));
        let chunk = &mut block[..n];
        file.read_exact_at(chunk, start)?;
        for section in chunk.as_chunks::<64>().0 {
            let ty = u32::from_le_bytes([section[4], section[5], section[6], section[7]]);
            if !matches!(ty, SHT_NULL | SHT_NOBITS)
                && word(section, 24)
                    .checked_add(word(section, 32))
                    .is_none_or(|end| end > len)
            {
                return Ok(false);
            }
        }
        start += n as u64;
        remaining -= n as u64;
    }
    Ok(true)
}

/// Only a terminated table of complete ELF64 entries can distinguish PIE from a library.
fn dynamic_pie(file: &File, mut offset: u64, size: u64) -> io::Result<Option<bool>> {
    const DT_STRTAB: u64 = 5;
    const DT_SYMTAB: u64 = 6;
    const DT_SYMENT: u64 = 11;
    const DT_FLAGS_1: u64 = 0x6fff_fffb;
    const DF_1_PIE: u64 = 0x0800_0000;
    let Ok(mut remaining) = usize::try_from(size) else {
        return Ok(None);
    };
    if !remaining.is_multiple_of(16) || remaining > 65_536 {
        return Ok(None);
    }
    let mut block = [0; 512];
    let mut flags = None;
    let mut strings = false;
    let mut symbols = false;
    while remaining > 0 {
        let n = remaining.min(block.len());
        file.read_exact_at(&mut block[..n], offset)?;
        for entry in block[..n].as_chunks::<16>().0 {
            let value = word(entry, 8);
            match word(entry, 0) {
                0 => {
                    let pie = flags.is_some_and(|f| f & DF_1_PIE != 0);
                    return Ok((strings && symbols).then_some(pie));
                }
                DT_STRTAB if !strings && value != 0 => strings = true,
                DT_SYMTAB if !symbols && value != 0 => symbols = true,
                DT_FLAGS_1 if flags.is_none() => flags = Some(value),
                DT_STRTAB | DT_SYMTAB | DT_FLAGS_1 => return Ok(None),
                DT_SYMENT if value != 24 => return Ok(None),
                _ => {}
            }
        }
        offset += n as u64;
        remaining -= n;
    }
    Ok(None)
}
