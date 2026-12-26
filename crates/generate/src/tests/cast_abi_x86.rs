//! Small x86-64 object decoder for cast-ABI word dataflow.

const RAX: u8 = 0;
const RDX: u8 = 2;
const RSP: u8 = 4;
const RDI: u8 = 7;
const RSI: u8 = 6;
const UNKNOWN: u8 = 0;
const FIRST_INPUT: u8 = 1;
const SECOND_INPUT: u8 = 2;
const FIRST_RETURN: u8 = 3;
const SECOND_RETURN: u8 = 4;
const ADDRESS: u8 = 5;

#[derive(Clone, Copy)]
struct Machine {
    tag: u8,
    address_offset: i64,
}

#[derive(Clone, Copy)]
enum Operand {
    Register(u8),
    Memory { base: u8, offset: i64 },
    Rip,
}

#[derive(Clone, Copy)]
struct Insn {
    opcode: u8,
    reg: u8,
    operand: Operand,
    len: usize,
}

fn machine(tag: u8) -> Machine {
    Machine {
        tag,
        address_offset: 0,
    }
}

fn address(offset: i64) -> Machine {
    Machine {
        tag: ADDRESS,
        address_offset: offset,
    }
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

fn memory_operand(part: &[u8], modrm: u8) -> Option<(Operand, usize)> {
    let mode = modrm >> 6;
    let rm = modrm & 7;
    if mode == 3 {
        return Some((Operand::Register(rm), 0));
    }
    if mode == 0 && rm == 5 {
        return Some((Operand::Rip, 4));
    }
    let mut consumed = 0usize;
    let base = if rm == 4 {
        let sib = *part.first()?;
        consumed = 1;
        if (sib >> 3) & 7 != 4 {
            return None;
        }
        sib & 7
    } else {
        rm
    };
    let (offset, disp_len) = displacement(&part[consumed..], mode)?;
    Some((Operand::Memory { base, offset }, consumed + disp_len))
}

fn x86_insn(bytes: &[u8], index: usize) -> Option<Insn> {
    let part = bytes.get(index..)?;
    if part.len() < 3 || part[0] != 0x48 || !matches!(part[1], 0x89 | 0x8b | 0x8d) {
        return None;
    }
    let modrm = part[2];
    let reg = (modrm >> 3) & 7;
    let (operand, extra) = memory_operand(&part[3..], modrm)?;
    Some(Insn {
        opcode: part[1],
        reg,
        operand,
        len: 3 + extra,
    })
}

fn stack_offset(registers: &[Machine; 16], base: u8, offset: i64) -> Option<i64> {
    if base == RSP {
        return Some(offset);
    }
    let base_value = registers[usize::from(base)];
    (base_value.tag == ADDRESS).then_some(base_value.address_offset + offset)
}

fn apply_mov(
    registers: &mut [Machine; 16],
    memory: &mut std::collections::BTreeMap<i64, Machine>,
    insn: Insn,
) {
    match (insn.opcode, insn.operand) {
        (0x89, Operand::Register(target)) => {
            registers[usize::from(target)] = registers[usize::from(insn.reg)];
        }
        (0x89, Operand::Memory { base, offset }) => {
            if let Some(key) = stack_offset(registers, base, offset) {
                memory.insert(key, registers[usize::from(insn.reg)]);
            }
        }
        (0x8b, Operand::Register(source)) => {
            registers[usize::from(insn.reg)] = registers[usize::from(source)];
        }
        (0x8b, Operand::Memory { base, offset }) => {
            registers[usize::from(insn.reg)] = stack_offset(registers, base, offset)
                .and_then(|key| memory.get(&key).copied())
                .unwrap_or(machine(UNKNOWN));
        }
        (0x8d, Operand::Memory { base, offset }) => {
            registers[usize::from(insn.reg)] =
                stack_offset(registers, base, offset).map_or(machine(UNKNOWN), address);
        }
        _ => registers[usize::from(insn.reg)] = machine(UNKNOWN),
    }
}

fn stack_adjust_len(part: &[u8]) -> Option<usize> {
    if part.len() >= 4 && part[0] == 0x48 && part[1] == 0x83 && matches!(part[2], 0xc4 | 0xec) {
        return Some(4);
    }
    None
}

fn rip_load_len(part: &[u8]) -> Option<usize> {
    if part.len() >= 7 && part[0] == 0x48 && part[1] == 0x8b && part[2] == 0x05 {
        return Some(7);
    }
    None
}

fn neutral_len(part: &[u8]) -> Option<usize> {
    if matches!(part.first(), Some(0x55 | 0x5d)) {
        return Some(1);
    }
    stack_adjust_len(part).or_else(|| rip_load_len(part))
}

fn adjacent_words(
    memory: &std::collections::BTreeMap<i64, Machine>,
    first: u8,
    second: u8,
) -> bool {
    memory.iter().any(|(offset, value)| {
        value.tag == first
            && memory
                .get(&(offset + 8))
                .is_some_and(|next| next.tag == second)
    })
}

fn call_step(
    registers: &mut [Machine; 16],
    memory: &std::collections::BTreeMap<i64, Machine>,
) -> bool {
    let ordered = registers[usize::from(RDI)].tag == FIRST_INPUT
        && registers[usize::from(RSI)].tag == SECOND_INPUT
        && adjacent_words(memory, FIRST_INPUT, SECOND_INPUT);
    *registers = [machine(UNKNOWN); 16];
    registers[usize::from(RAX)] = machine(FIRST_RETURN);
    registers[usize::from(RDX)] = machine(SECOND_RETURN);
    ordered
}

fn returned(
    registers: &[Machine; 16],
    memory: &std::collections::BTreeMap<i64, Machine>,
    call_seen: bool,
    ordered_call: bool,
) -> bool {
    call_seen
        && ordered_call
        && registers[usize::from(RAX)].tag == FIRST_RETURN
        && registers[usize::from(RDX)].tag == SECOND_RETURN
        && adjacent_words(memory, FIRST_RETURN, SECOND_RETURN)
}

/// Whether `SysV` x86-64 cast words round-trip through argument and return registers in order.
pub(super) fn sysv_cast_dataflow_is_ordered(bytes: &[u8]) -> bool {
    let mut registers = [machine(UNKNOWN); 16];
    let mut memory = std::collections::BTreeMap::new();
    registers[usize::from(RDI)] = machine(FIRST_INPUT);
    registers[usize::from(RSI)] = machine(SECOND_INPUT);
    let mut call_seen = false;
    let mut ordered_call = false;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == 0xc3 {
            return returned(&registers, &memory, call_seen, ordered_call);
        }
        if bytes[index..].starts_with(&[0xff, 0xd0]) {
            ordered_call = call_step(&mut registers, &memory);
            call_seen = true;
            index += 2;
            continue;
        }
        if let Some(insn) = x86_insn(bytes, index) {
            apply_mov(&mut registers, &mut memory, insn);
            index += insn.len;
            continue;
        }
        let Some(len) = neutral_len(&bytes[index..]) else {
            return false;
        };
        index += len;
    }
    false
}
