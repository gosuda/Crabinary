const X64_RAX: u8 = 0;
const X64_RDX: u8 = 2;

pub(super) const UNKNOWN: u8 = 0;
pub(super) const FIRST_INPUT: u8 = 1;
pub(super) const SECOND_INPUT: u8 = 2;
pub(super) const FIRST_RETURN: u8 = 3;
pub(super) const SECOND_RETURN: u8 = 4;
pub(super) const FIRST_CONSTANT: u8 = 5;
pub(super) const SECOND_CONSTANT: u8 = 6;

#[derive(Clone, Copy)]
pub(super) enum MovOperand {
    Register(u8),
    Stack(u64),
    Rip,
    Other,
}

fn x64_mov_operand(bytes: &[u8], modrm: u8, rex: u8) -> (MovOperand, usize) {
    let mode = modrm >> 6;
    let rm = modrm & 7;
    if mode == 3 {
        let extended = rm + if rex & 1 == 0 { 0 } else { 8 };
        return (MovOperand::Register(extended), 0);
    }
    if mode == 0 && rm == 5 {
        return (MovOperand::Rip, 4);
    }
    if rm != 4 || bytes.first().copied() != Some(0x24) {
        return (MovOperand::Other, 0);
    }
    match mode {
        0 => (MovOperand::Stack(0), 1),
        1 => (MovOperand::Stack(u64::from(bytes[1])), 2),
        _ => (MovOperand::Other, 0),
    }
}

fn x64_mov(bytes: &[u8], index: usize) -> Option<(u8, u8, MovOperand, usize)> {
    let part = bytes.get(index..)?;
    if part.len() < 3 || !(0x48..=0x4f).contains(&part[0]) || !matches!(part[1], 0x89 | 0x8b | 0x8d)
    {
        return None;
    }
    let rex = part[0];
    let modrm = part[2];
    let register = ((modrm >> 3) & 7) + if rex & 4 == 0 { 0 } else { 8 };
    let (operand, extra) = x64_mov_operand(&part[3..], modrm, rex);
    if matches!(operand, MovOperand::Other) {
        return None;
    }
    Some((part[1], register, operand, 3 + extra))
}

fn apply_x64_mov(
    registers: &mut [u8; 16],
    memory: &mut std::collections::BTreeMap<u64, u8>,
    opcode: u8,
    register: u8,
    operand: MovOperand,
    rip_is_relocation: bool,
) {
    match (opcode, operand) {
        (0x89, MovOperand::Register(target)) => {
            registers[usize::from(target)] = registers[usize::from(register)];
        }
        (0x89, MovOperand::Stack(offset)) => {
            memory.insert(offset, registers[usize::from(register)]);
        }
        (0x8b, MovOperand::Register(source)) => {
            registers[usize::from(register)] = registers[usize::from(source)];
        }
        (0x8b, MovOperand::Stack(offset)) => {
            registers[usize::from(register)] = memory.get(&offset).copied().unwrap_or(UNKNOWN);
        }
        (0x8b | 0x8d, MovOperand::Rip) if rip_is_relocation => {
            registers[usize::from(register)] = 7;
        }
        (0x8b | 0x8d, MovOperand::Rip) => {
            registers[usize::from(register)] = UNKNOWN;
        }
        _ => {}
    }
}
fn x64_stack_adjust_len(part: &[u8]) -> Option<usize> {
    let matched =
        part.len() >= 4 && part[0] == 0x48 && part[1] == 0x83 && matches!(part[2], 0xc4 | 0xec);
    matched.then_some(4)
}
fn x64_neutral_len(bytes: &[u8], index: usize) -> Option<usize> {
    if matches!(bytes.get(index), Some(0x55 | 0x5d)) {
        return Some(1);
    }
    x64_stack_adjust_len(bytes.get(index..)?)
}

fn adjacent_words(memory: &std::collections::BTreeMap<u64, u8>, first: u8, second: u8) -> bool {
    memory.iter().any(|(offset, value)| {
        *value == first && memory.get(&(*offset + 8)).copied() == Some(second)
    })
}

fn x64_returned(
    registers: &[u8; 16],
    memory: &std::collections::BTreeMap<u64, u8>,
    call_seen: bool,
    ordered_call_args: bool,
) -> bool {
    call_seen
        && ordered_call_args
        && registers[usize::from(X64_RAX)] == FIRST_RETURN
        && registers[usize::from(X64_RDX)] == SECOND_RETURN
        && adjacent_words(memory, FIRST_RETURN, SECOND_RETURN)
}

fn x64_call_step(
    registers: &mut [u8; 16],
    memory: &std::collections::BTreeMap<u64, u8>,
    first_input: u8,
    second_input: u8,
) -> bool {
    let ordered = registers[usize::from(first_input)] == FIRST_INPUT
        && registers[usize::from(second_input)] == SECOND_INPUT
        && adjacent_words(memory, FIRST_INPUT, SECOND_INPUT);
    *registers = [UNKNOWN; 16];
    registers[usize::from(X64_RAX)] = FIRST_RETURN;
    registers[usize::from(X64_RDX)] = SECOND_RETURN;
    ordered
}

fn x64_mov_imm(bytes: &[u8], index: usize) -> Option<(u8, u64, usize)> {
    let part = bytes.get(index..)?;
    if part.len() >= 6 && (0xb8..=0xbf).contains(&part[0]) {
        let register = part[0] - 0xb8;
        let imm = u32::from_le_bytes([part[1], part[2], part[3], part[4]]);
        return Some((register, u64::from(imm), 5));
    }
    if part.len() < 7 || part[0] != 0x48 || part[1] != 0xc7 || part[2] & 0xf8 != 0xc0 {
        return None;
    }
    let register = part[2] & 7;
    let imm = u32::from_le_bytes([part[3], part[4], part[5], part[6]]);
    Some((register, u64::from(imm), 7))
}

fn x64_indirect_call_len(bytes: &[u8], index: usize) -> Option<usize> {
    let part = bytes.get(index..)?;
    if part.len() >= 2 && part[0] == 0xff && part[1] & 0xf8 == 0xd0 {
        return Some(2);
    }
    if part.len() >= 3 && part[0] == 0x41 && part[1] == 0xff && part[2] & 0xf8 == 0xd0 {
        return Some(3);
    }
    None
}

fn x64_apply_imm(registers: &mut [u8; 16], register: u8, imm: u64) {
    registers[usize::from(register)] = match imm {
        7 => FIRST_CONSTANT,
        9 => SECOND_CONSTANT,
        _ => UNKNOWN,
    };
}

fn x64_add_imm(bytes: &[u8], index: usize) -> Option<(u8, u64, usize)> {
    let part = bytes.get(index..)?;
    if part.len() < 7
        || !(0x48..=0x4f).contains(&part[0])
        || part[1] != 0x81
        || part[2] & 0xf8 != 0xc0
    {
        return None;
    }
    let rex = part[0];
    let register = (part[2] & 7) + if rex & 1 == 0 { 0 } else { 8 };
    let imm = u32::from_le_bytes([part[3], part[4], part[5], part[6]]);
    Some((register, u64::from(imm), 7))
}

fn x64_instruction_len(bytes: &[u8], index: usize) -> Option<usize> {
    if let Some((_, _, _, len)) = x64_mov(bytes, index) {
        return Some(len);
    }
    if let Some((_, _, len)) = x64_mov_imm(bytes, index) {
        return Some(len);
    }
    if let Some((_, _, len)) = x64_add_imm(bytes, index) {
        return Some(len);
    }
    x64_neutral_len(bytes, index)
}

pub(super) fn x64_pair_dataflow_is_ordered(
    bytes: &[u8],
    first_input: u8,
    second_input: u8,
) -> bool {
    let mut registers = [UNKNOWN; 16];
    let mut memory = std::collections::BTreeMap::new();
    registers[usize::from(first_input)] = FIRST_INPUT;
    registers[usize::from(second_input)] = SECOND_INPUT;
    let mut call_seen = false;
    let mut ordered_call_args = false;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0xc3 {
            return x64_returned(&registers, &memory, call_seen, ordered_call_args);
        }
        if bytes[index..].starts_with(&[0xff, 0xd0]) {
            ordered_call_args = x64_call_step(&mut registers, &memory, first_input, second_input);
            call_seen = true;
            index += 2;
            continue;
        }
        if let Some((opcode, register, operand, _)) = x64_mov(bytes, index) {
            apply_x64_mov(
                &mut registers,
                &mut memory,
                opcode,
                register,
                operand,
                false,
            );
        }
        let Some(len) = x64_instruction_len(bytes, index) else {
            return false;
        };
        index += len;
    }
    false
}

pub(super) fn x64_pair_constants_are_ordered(
    bytes: &[u8],
    first_input: u8,
    second_input: u8,
) -> bool {
    x64_pair_constants_are_ordered_inner(bytes, first_input, second_input, None)
}

pub(super) fn x64_relocated_pair_constants_are_ordered(
    bytes: &[u8],
    relocation_offset: u64,
    first_input: u8,
    second_input: u8,
) -> bool {
    x64_pair_constants_are_ordered_inner(bytes, first_input, second_input, Some(relocation_offset))
}

fn x64_apply_add(registers: &mut [u8; 16], register: u8, imm: u64) {
    let current = registers[usize::from(register)];
    registers[usize::from(register)] = if imm == 3 && current == 7 {
        FIRST_CONSTANT
    } else {
        UNKNOWN
    };
}

fn x64_pair_constants_are_ordered_inner(
    bytes: &[u8],
    first_input: u8,
    second_input: u8,
    relocation_offset: Option<u64>,
) -> bool {
    let mut registers = [UNKNOWN; 16];
    let mut memory = std::collections::BTreeMap::new();
    let mut index = 0;
    while index < bytes.len() {
        if x64_indirect_call_len(bytes, index).is_some() {
            return registers[usize::from(first_input)] == FIRST_CONSTANT
                && registers[usize::from(second_input)] == SECOND_CONSTANT;
        }
        if let Some((register, imm, _)) = x64_add_imm(bytes, index) {
            x64_apply_add(&mut registers, register, imm);
        } else if let Some((register, imm, _)) = x64_mov_imm(bytes, index) {
            x64_apply_imm(&mut registers, register, imm);
        } else if let Some((opcode, register, operand, _)) = x64_mov(bytes, index) {
            let rip_is_relocation = relocation_offset == Some((index + 3) as u64);
            apply_x64_mov(
                &mut registers,
                &mut memory,
                opcode,
                register,
                operand,
                rip_is_relocation,
            );
        }
        let Some(len) = x64_instruction_len(bytes, index) else {
            return false;
        };
        index += len;
    }
    false
}

fn aarch64_unscaled_access(insn: u32) -> Option<(bool, u8, u64)> {
    let store = (insn & 0xffe0_0000) == 0xf800_0000;
    let load = (insn & 0xffe0_0000) == 0xf840_0000;
    if !store && !load || ((insn >> 5) & 31) != 31 {
        return None;
    }
    let offset = (insn >> 12) & 0x1ff;
    if offset & 0x100 != 0 {
        return None;
    }
    Some((load, (insn & 31) as u8, u64::from(offset)))
}

fn aarch64_neutral(insn: u32) -> bool {
    matches!(
        insn,
        0xa9bf_7bfd
            | 0x9100_03fd
            | 0xd100_c3ff
            | 0x9100_c3ff
            | 0xa8c1_7bfd
            | 0x9000_000e
            | 0xf940_01ce
    )
}

fn aarch64_memory_step(
    registers: &mut [u8; 32],
    memory: &mut std::collections::BTreeMap<u64, u8>,
    insn: u32,
) {
    if let Some((load, register, offset)) = aarch64_unscaled_access(insn) {
        if load {
            registers[usize::from(register)] = memory.get(&offset).copied().unwrap_or(UNKNOWN);
        } else {
            memory.insert(offset, registers[usize::from(register)]);
        }
    }
}

fn aarch64_returned(
    registers: &[u8; 32],
    memory: &std::collections::BTreeMap<u64, u8>,
    call_seen: bool,
    ordered_call_args: bool,
) -> bool {
    call_seen
        && ordered_call_args
        && registers[0] == FIRST_RETURN
        && registers[1] == SECOND_RETURN
        && adjacent_words(memory, FIRST_RETURN, SECOND_RETURN)
}

fn aarch64_call_step(
    registers: &mut [u8; 32],
    memory: &std::collections::BTreeMap<u64, u8>,
) -> bool {
    let ordered = registers[0] == FIRST_INPUT
        && registers[1] == SECOND_INPUT
        && adjacent_words(memory, FIRST_INPUT, SECOND_INPUT);
    *registers = [UNKNOWN; 32];
    registers[0] = FIRST_RETURN;
    registers[1] = SECOND_RETURN;
    ordered
}

fn aarch64_instruction_step(
    registers: &mut [u8; 32],
    memory: &mut std::collections::BTreeMap<u64, u8>,
    insn: u32,
) -> bool {
    if aarch64_neutral(insn) {
        return true;
    }
    if aarch64_unscaled_access(insn).is_none() {
        return false;
    }
    aarch64_memory_step(registers, memory, insn);
    true
}

pub(super) fn aarch64_pair_dataflow_is_ordered(bytes: &[u8]) -> bool {
    let mut registers = [UNKNOWN; 32];
    let mut memory = std::collections::BTreeMap::new();
    registers[0] = FIRST_INPUT;
    registers[1] = SECOND_INPUT;
    let mut call_seen = false;
    let mut ordered_call_args = false;
    for part in bytes.as_chunks::<4>().0 {
        let insn = u32::from_le_bytes(*part);
        if insn == 0xd65f_03c0 {
            return aarch64_returned(&registers, &memory, call_seen, ordered_call_args);
        }
        if (insn & 0xffff_fc1f) == 0xd63f_0000 {
            ordered_call_args = aarch64_call_step(&mut registers, &memory);
            call_seen = true;
            continue;
        }
        if !aarch64_instruction_step(&mut registers, &mut memory, insn) {
            return false;
        }
    }
    false
}
