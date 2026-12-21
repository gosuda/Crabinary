//! Bind fresh GNU archives to the final inputs of rustc's `link_rlib`.

extern crate rustc_codegen_ssa;

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;

use rustc_metadata::EncodedMetadata;
use rustc_structures::CrateType;

use self::rustc_codegen_ssa::CompiledModules;
use super::{ELF_MAGIC, ELF64_HEADER_LEN, elf_rmeta, validate_metadata_slice};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Content {
    len: u64,
    digest: blake3::Hash,
}

impl Content {
    fn read(file: &File, start: u64, len: u64) -> io::Result<Self> {
        let mut hash = blake3::Hasher::new();
        let mut buf = [0; 16 * 1024];
        let mut done = 0;
        while done < len {
            let n = usize::try_from(len - done).map_err(|_| io::ErrorKind::InvalidData)?;
            let n = n.min(buf.len());
            let block = &mut buf[..n];
            file.read_exact_at(block, start + done)?;
            hash.update(block);
            done += u64::try_from(n).map_err(|_| io::ErrorKind::InvalidData)?;
        }
        Ok(Self {
            len,
            digest: hash.finalize(),
        })
    }

    fn matches_metadata(self, file: &File, start: u64, size: u64) -> io::Result<bool> {
        let mut header = [0; ELF64_HEADER_LEN];
        if size >= 64 {
            file.read_exact_at(&mut header, start)?;
        }
        let (offset, len) = if header.starts_with(&ELF_MAGIC) {
            let Some(region) = elf_rmeta(&header, size, |at, dest| {
                file.read_exact_at(dest, start + at)
            })?
            else {
                return Ok(false);
            };
            region
        } else {
            (0, size)
        };
        Ok(len == self.len && Self::read(file, start + offset, len)? == self)
    }
}

struct Input {
    name: Box<[u8]>,
    content: Content,
    allocator: bool,
}

pub(crate) struct ArchiveEvidence {
    metadata: Option<Content>,
    inputs: Vec<Input>,
    static_payload: bool,
}

impl ArchiveEvidence {
    pub(crate) fn capture(
        modules: &CompiledModules,
        metadata: &EncodedMetadata,
        kinds: &[CrateType],
    ) -> io::Result<Self> {
        let staticlib = kinds.contains(&CrateType::StaticLib);
        let metadata = if kinds.contains(&CrateType::Rlib) {
            let bytes = metadata.stub_or_full();
            validate_metadata_slice(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            Some(Content {
                len: u64::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?,
                digest: blake3::hash(bytes),
            })
        } else {
            None
        };
        let mut evidence = Self {
            metadata,
            inputs: Vec::new(),
            static_payload: false,
        };
        if metadata.is_none() && !staticlib {
            return Ok(evidence);
        }
        let allocator = modules.allocator_module.iter().filter(|_| staticlib);
        for (module, allocator) in modules
            .modules
            .iter()
            .map(|m| (m, false))
            .chain(allocator.map(|m| (m, true)))
        {
            evidence.static_payload |=
                staticlib && (module.object.is_some() || module.global_asm_object.is_some());
            let dwarf = module.dwarf_object.iter().filter(|_| !allocator);
            for path in module
                .object
                .iter()
                .chain(&module.global_asm_object)
                .chain(dwarf)
            {
                let name = path.file_name().ok_or(io::ErrorKind::InvalidData)?;
                let file = File::open(path)?;
                let stat = file.metadata()?;
                let len = stat.len();
                if !stat.is_file() || len == 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                evidence.inputs.push(Input {
                    name: name.as_bytes().into(),
                    content: Content::read(&file, 0, len)?,
                    allocator,
                });
            }
        }
        Ok(evidence)
    }

    pub(crate) fn matches(&self, file: &File, ty: CrateType) -> io::Result<bool> {
        let mut metadata = match ty {
            CrateType::Rlib if self.metadata.is_some() => self.metadata,
            CrateType::StaticLib if self.static_payload => None,
            _ => return Ok(false),
        };

        let mut names = HashMap::new();
        let mut counts = HashMap::new();
        let mut longest = b"lib.rmeta".len();
        for input in &self.inputs {
            if input.allocator && ty != CrateType::StaticLib {
                continue;
            }
            longest = longest.max(input.name.len());
            let next = names.len();
            let id = *names.entry(input.name.as_ref()).or_insert(next);
            *counts.entry((id, input.content)).or_insert(0_usize) += 1;
        }

        let valid = scan(file, longest, |name, start, size| {
            if ty == CrateType::Rlib && name == b"lib.rmeta" {
                let Some(expected) = metadata.take() else {
                    return Ok(false);
                };
                return expected.matches_metadata(file, start, size);
            }
            let Some(&id) = names.get(name) else {
                return Ok(true);
            };
            let key = (id, Content::read(file, start, size)?);
            let Some(count) = counts.get_mut(&key) else {
                return Ok(true);
            };
            if *count == 0 {
                return Ok(false);
            }
            *count -= 1;
            Ok(true)
        })?;
        Ok(valid && metadata.is_none() && counts.values().all(|&count| count == 0))
    }
}

/// Walk the whole archive, even when all required members have already matched.
fn scan(
    file: &File,
    longest: usize,
    mut accept: impl FnMut(&[u8], u64, u64) -> io::Result<bool>,
) -> io::Result<bool> {
    let len = file.metadata()?.len();
    let mut magic = [0; 8];
    if len < 8 {
        return Ok(false);
    }
    file.read_exact_at(&mut magic, 0)?;
    if &magic != b"!<arch>\n" {
        return Ok(false);
    }
    let mut scratch = vec![0; longest + 4];
    let mut table = None;
    let mut at = 8;
    let mut header = [0; 60];
    while at < len {
        let Some((field, size)) = member_header(file, &mut header, at, len)? else {
            return Ok(false);
        };
        let start = at + 60;
        at = start + size + size % 2;
        if field == b"//" {
            let Some(size) = name_table_size(file, start, size)? else {
                return Ok(false);
            };
            if table.replace((start, size)).is_some() {
                return Ok(false);
            }
            continue;
        }
        match member_name(file, field, table, &mut scratch)? {
            Name::Invalid => return Ok(false),
            Name::Exact(name) if !accept(name, start, size)? => return Ok(false),
            Name::Exact(_) | Name::Skip => {}
        }
    }
    Ok(true)
}

fn decimal(field: &[u8]) -> Option<u64> {
    let digits = std::str::from_utf8(field).ok()?.trim_end_matches(' ');
    if !digits.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    digits.parse().ok()
}

fn member_header<'a>(
    file: &File,
    header: &'a mut [u8; 60],
    offset: u64,
    len: u64,
) -> io::Result<Option<(&'a [u8], u64)>> {
    if len - offset < 60 {
        return Ok(None);
    }
    file.read_exact_at(header, offset)?;
    let at = offset + 60;
    let Some(last) = header[..16].iter().rposition(|&b| b != b' ') else {
        return Ok(None);
    };
    let Some(size) = decimal(&header[48..58]) else {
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
    Ok(Some((&header[..=last], size)))
}

/// Validate every terminator once, excluding GNU's optional final alignment
/// newline. Repeated references cannot force repeated scans of a long name.
fn name_table_size(file: &File, start: u64, size: u64) -> io::Result<Option<u64>> {
    let mut buf = [0; 8192];
    let mut at = 0;
    let mut entry = 0;
    let mut previous = 0;
    while at < size {
        let n = usize::try_from(size - at).map_err(|_| io::ErrorKind::InvalidData)?;
        let n = n.min(buf.len());
        let block = &mut buf[..n];
        file.read_exact_at(block, start + at)?;
        for &byte in block.iter() {
            match byte {
                0 => return Ok(None),
                b'\n' if entry == at && at + 1 == size && at % 2 == 1 => return Ok(Some(at)),
                b'\n' if at - entry < 2 || previous != b'/' => return Ok(None),
                b'\n' => entry = at + 1,
                _ => {}
            }
            previous = byte;
            at += 1;
        }
    }
    Ok((entry == size).then_some(size))
}

enum Name<'a> {
    Exact(&'a [u8]),
    Skip,
    Invalid,
}

/// Scratch holds the preceding delimiter, the longest required basename and
/// its terminator. Besides symbol tables, only strictly longer, validated names can be skipped.
fn member_name<'a>(
    file: &File,
    field: &'a [u8],
    table: Option<(u64, u64)>,
    scratch: &'a mut [u8],
) -> io::Result<Name<'a>> {
    if matches!(field, b"/" | b"/SYM64/") {
        return Ok(Name::Skip);
    }
    let Some(reference) = field.strip_prefix(b"/") else {
        return Ok(match field.strip_suffix(b"/") {
            Some(name) if !name.is_empty() => Name::Exact(name),
            _ => Name::Invalid,
        });
    };
    let (Some(index), Some((start, size))) = (decimal(reference), table) else {
        return Ok(Name::Invalid);
    };
    if index >= size || index == 1 {
        return Ok(Name::Invalid);
    }
    let before = index.min(2);
    let available =
        usize::try_from(size - index + before).map_err(|_| io::ErrorKind::InvalidData)?;
    let n = available.min(scratch.len());
    file.read_exact_at(&mut scratch[..n], start + index - before)?;
    let before = usize::try_from(before).map_err(|_| io::ErrorKind::InvalidData)?;
    let (prefix, tail) = scratch[..n].split_at(before);
    if !prefix.is_empty() && prefix != b"/\n" {
        return Ok(Name::Invalid);
    }
    Ok(match tail.windows(2).position(|pair| pair == b"/\n") {
        Some(end) => Name::Exact(&tail[..end]),
        None => Name::Skip,
    })
}
