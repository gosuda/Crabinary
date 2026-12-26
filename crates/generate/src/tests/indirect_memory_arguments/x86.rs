//! Small x86-64 object decoder for indirect-memory copy invariants.

const RAX: u8 = 0;
const RDI: u8 = 7;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MemKey {
    base: u8,
    offset: i64,
}

#[derive(Clone, Copy)]
struct Mov {
    load: bool,
    reg: u8,
    key: MemKey,
}

fn displacement(part: &[u8], mode: u8) -> Option<(i64, usize)> {
    match mode {
        0 => Some((0, 0)),
        1 => Some((i64::from((*part.first()?).cast_signed()), 1)),
        2 => {
            let bytes = part.get(..4)?;
            Some((
                i64::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
                4,
            ))
        }
        _ => None,
    }
}

fn memory_operand(part: &[u8], modrm: u8, rex_b: bool) -> Option<(u8, i64, usize)> {
    let mode = modrm >> 6;
    if mode == 3 {
        return None;
    }
    let rm = modrm & 7;
    let extension = u8::from(rex_b) * 8;
    let mut consumed = 0usize;
    let base = if rm == 4 {
        let sib = *part.first()?;
        consumed = 1;
        if (sib >> 3) & 7 != 4 {
            return None;
        }
        (sib & 7) + extension
    } else {
        rm + extension
    };
    if mode == 0 && rm == 5 {
        return None;
    }
    let (offset, disp_len) = displacement(&part[consumed..], mode)?;
    Some((base, offset, consumed + disp_len))
}

fn x86_mov64(bytes: &[u8], index: usize) -> Option<Mov> {
    let part = bytes.get(index..)?;
    if part.len() < 3 || part[0] & 0xf0 != 0x40 || part[0] & 0x08 == 0 {
        return None;
    }
    let opcode = part[1];
    if !matches!(opcode, 0x89 | 0x8b) {
        return None;
    }
    let modrm = part[2];
    let reg = ((modrm >> 3) & 7) + u8::from(part[0] & 0x04 != 0) * 8;
    let (base, offset, _extra) = memory_operand(&part[3..], modrm, part[0] & 0x01 != 0)?;
    Some(Mov {
        load: opcode == 0x8b,
        reg,
        key: MemKey { base, offset },
    })
}

fn x86_lea64(bytes: &[u8], index: usize) -> Option<Mov> {
    let part = bytes.get(index..)?;
    if part.len() < 3 || part[0] & 0xf0 != 0x40 || part[0] & 0x08 == 0 || part[1] != 0x8d {
        return None;
    }
    let modrm = part[2];
    let reg = ((modrm >> 3) & 7) + u8::from(part[0] & 0x04 != 0) * 8;
    let (base, offset, _extra) = memory_operand(&part[3..], modrm, part[0] & 0x01 != 0)?;
    Some(Mov {
        load: false,
        reg,
        key: MemKey { base, offset },
    })
}

fn x86_store_imm64(bytes: &[u8], index: usize) -> Option<MemKey> {
    let part = bytes.get(index..)?;
    if part.len() < 3 || part[0] & 0xf0 != 0x40 || part[0] & 0x08 == 0 || part[1] != 0xc7 {
        return None;
    }
    let modrm = part[2];
    if (modrm >> 3) & 7 != 0 {
        return None;
    }
    let (base, offset, _extra) = memory_operand(&part[3..], modrm, part[0] & 0x01 != 0)?;
    Some(MemKey { base, offset })
}

fn is_first_input_load(mov: Mov) -> bool {
    mov.load && mov.reg == RAX && mov.key.base == RDI && mov.key.offset == 0
}

fn is_input_mutation(key: MemKey) -> bool {
    key.base == RDI && key.offset == 0
}

fn observe_input_memory_use(
    bytes: &[u8],
    index: usize,
    first_word_loaded: &mut Option<usize>,
    memory_mutated: &mut Option<usize>,
) {
    if let Some(mov) = x86_mov64(bytes, index)
        && is_first_input_load(mov)
    {
        *first_word_loaded = Some(index);
    }
    if let Some(key) = x86_store_imm64(bytes, index)
        && is_input_mutation(key)
    {
        *memory_mutated = Some(index);
    }
}

pub(super) fn uses_indirect_input_as_argument_memory(bytes: &[u8]) -> bool {
    let mut first_word_loaded = None;
    let mut memory_mutated = None;
    for index in 0..bytes.len() {
        observe_input_memory_use(bytes, index, &mut first_word_loaded, &mut memory_mutated);
    }
    match (first_word_loaded, memory_mutated) {
        (Some(load), Some(store)) => load < store,
        _ => false,
    }
}

fn copy_ranges(copies: &[(MemKey, MemKey)]) -> Option<(MemKey, MemKey)> {
    copies.iter().find_map(|(first_source, first_destination)| {
        let ordered = (0..4).all(|word| {
            let step = i64::from(word) * 8;
            let source = MemKey {
                base: first_source.base,
                offset: first_source.offset + step,
            };
            let destination = MemKey {
                base: first_destination.base,
                offset: first_destination.offset + step,
            };
            copies.contains(&(source, destination))
        });
        if ordered && first_source.offset + 32 <= first_destination.offset {
            Some((*first_source, *first_destination))
        } else {
            None
        }
    })
}

fn record_copy_mov(
    mov: Mov,
    load_sources: &mut [Option<MemKey>; 16],
    copies: &mut Vec<(MemKey, MemKey)>,
) {
    if mov.load {
        load_sources[usize::from(mov.reg)] = Some(mov.key);
    } else if let Some(source) = load_sources[usize::from(mov.reg)] {
        copies.push((source, mov.key));
    }
}

pub(super) fn copies_call_argument_to_distinct_temporary(bytes: &[u8]) -> bool {
    let mut load_sources = [None; 16];
    let mut copies = Vec::new();
    let mut rdi_pointer = None;
    for index in 0..bytes.len() {
        if let Some(mov) = x86_mov64(bytes, index) {
            record_copy_mov(mov, &mut load_sources, &mut copies);
        }
        if let Some(lea) = x86_lea64(bytes, index)
            && lea.reg == RDI
        {
            rdi_pointer = Some(lea.key);
        }
    }
    let Some((_, first_destination)) = copy_ranges(&copies) else {
        return false;
    };
    rdi_pointer == Some(first_destination)
}

/// Whether the x86-64 object aligns the outgoing indirect argument pointer to 32 bytes.
pub(super) fn aligns_indirect_temporary_to_32(text: &[u8]) -> bool {
    text.windows(4)
        .any(|window| window == [0x48, 0x83, 0xe7, 0xe0])
}

fn position(text: &[u8], needle: &[u8]) -> Option<usize> {
    text.windows(needle.len())
        .position(|window| window == needle)
}

/// Whether the x86-64 object copies 128 bytes into the outgoing stack argument memory.
pub(super) fn copies_128_bytes_in_a_loop(text: &[u8]) -> bool {
    let lea_rcx_rsp = [0x48, 0x8d, 0x0c, 0x24];
    let compare_limit = [0x48, 0x81, 0xfa, 0x80, 0x00, 0x00, 0x00];
    let copy_qword = [0x48, 0x8b, 0x34, 0x10, 0x48, 0x89, 0x34, 0x11];
    let lea_rdi_rsp = [0x48, 0x8d, 0x3c, 0x24];
    let call_rax = [0xff, 0xd0];
    let positions = [
        position(text, &lea_rcx_rsp),
        position(text, &compare_limit),
        position(text, &copy_qword),
        position(text, &lea_rdi_rsp),
        position(text, &call_rax),
    ];
    let [Some(rcx), Some(compare), Some(copy), Some(rdi), Some(call)] = positions else {
        return false;
    };
    rcx < compare && compare < copy && copy < rdi && rdi < call
}

/// Whether the object copies four qwords from allocation memory to outgoing memory.
pub(super) fn copies_32_bytes_from_allocation(text: &[u8]) -> bool {
    let load_source = [0x4c, 0x8b, 0x1d, 0, 0, 0, 0];
    let load_four = [
        0x4d, 0x8b, 0x03, 0x4d, 0x8b, 0x4b, 0x08, 0x4d, 0x8b, 0x53, 0x10, 0x4d, 0x8b, 0x5b, 0x18,
    ];
    let store_four = [
        0x4c, 0x89, 0x04, 0x24, 0x4c, 0x89, 0x4c, 0x24, 0x08, 0x4c, 0x89, 0x54, 0x24, 0x10, 0x4c,
        0x89, 0x5c, 0x24, 0x18,
    ];
    let positions = [
        position(text, &load_source),
        position(text, &load_four),
        position(text, &store_four),
    ];
    let [Some(source), Some(loads), Some(stores)] = positions else {
        return false;
    };
    source < loads && loads < stores
}
