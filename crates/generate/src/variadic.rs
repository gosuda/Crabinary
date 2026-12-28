//! System V variadic calls. The caller passes in `AL` an upper bound of the
//! vector registers that hold arguments. A thunk sets AL, including zero for
//! an all-integer call, then jumps to the callee without changing its frame.

use crate::abi::Passing;
use crate::lower::{Lowered, scalar_value_type};
use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, types};
use instance::abi::Extension;
use instance::layout::Scalar;
use receipt::capability::capability_for_generate_construct;
use target_lexicon::{Architecture, BinaryFormat, Environment, OperatingSystem, Triple};

pub(crate) const THUNK_NAMESPACE: u32 = 4;

pub(crate) fn supported(triple: &Triple) -> bool {
    triple.architecture == Architecture::X86_64
        && triple.operating_system == OperatingSystem::Linux
        && triple.environment == Environment::Gnu
        && triple.binary_format == BinaryFormat::Elf
}

pub(crate) fn promote(
    passing: Passing,
    params: &mut [AbiParam],
    scalar: Scalar,
) -> Lowered<Passing> {
    let (Passing::One(from), [param]) = (passing, params) else {
        return Err(capability_for_generate_construct("c-variadic-call"));
    };
    let to = scalar_value_type(scalar)?;
    if from == to {
        return Ok(passing);
    }
    let extension = match (from, to, scalar) {
        (types::F32, types::F64, _) => Extension::None,
        (types::I8 | types::I16, types::I32, Scalar::Int { signed: true, .. }) => Extension::Sign,
        (types::I8 | types::I16, types::I32, _) => Extension::Zero,
        _ => return Err(capability_for_generate_construct("c-variadic-call")),
    };
    param.value_type = to;
    Ok(Passing::Promoted {
        from,
        to,
        extension,
    })
}

/// The encodings of `rdi`, `rsi`, `rdx`, `rcx`, `r8` and `r9`.
const INTEGER_REGISTERS: [u8; 6] = [7, 6, 2, 1, 8, 9];
const VECTOR_REGISTERS: usize = 8;
/// `jmp r11`.
const JUMP_R11: [u8; 3] = [0x41, 0xFF, 0xE3];

/// Where a thunk finds its callee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThunkCallee {
    /// The body symbol of a direct call.
    Symbol(u32),
    /// A function pointer in the integer register of this encoding.
    Register(u8),
    /// A function pointer this many bytes into the stack arguments.
    Stack(u32),
}

/// One thunk of a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Thunk {
    pub(crate) vector_registers: u8,
    pub(crate) callee: ThunkCallee,
}

impl Thunk {
    /// The machine code. A direct thunk ends in the 4-byte displacement of its
    /// jump, which the caller relocates.
    pub(crate) fn code(self) -> Vec<u8> {
        let set_al = [0xB0, self.vector_registers];
        match self.callee {
            ThunkCallee::Symbol(_) => [&set_al[..], &[0xE9, 0, 0, 0, 0]].concat(),
            ThunkCallee::Register(register) => {
                let rex = 0x49 | ((register >> 3) << 2);
                let modrm = 0xC3 | ((register & 7) << 3);
                [&[rex, 0x89, modrm][..], &set_al, &JUMP_R11].concat()
            }
            ThunkCallee::Stack(offset) => {
                let load = [0x4C, 0x8B, 0x9C, 0x24];
                let above_return = (offset + 8).to_le_bytes();
                [&load[..], &above_return, &set_al, &JUMP_R11].concat()
            }
        }
    }
}

fn in_vector_register(param: &AbiParam) -> bool {
    param.value_type.is_float() || param.value_type.is_vector()
}

/// The vector registers that hold arguments of `params`.
pub(crate) fn vector_registers(params: &[AbiParam]) -> u8 {
    params
        .iter()
        .filter(|param| in_vector_register(param))
        .take(VECTOR_REGISTERS)
        .map(|_| 1u8)
        .sum()
}

/// The argument registers and stack bytes taken so far, by the rules of
/// Cranelift's x64 argument assignment.
#[derive(Default)]
struct Taken {
    integers: usize,
    vectors: usize,
    stack: u32,
}

impl Taken {
    fn assign(&mut self, param: &AbiParam) {
        if let ArgumentPurpose::StructArgument(size) = param.purpose {
            self.stack += size;
        } else if param.value_type == types::I128 {
            self.integer_pair();
        } else if in_vector_register(param) {
            self.vector(param.value_type.bytes());
        } else if self.integers < INTEGER_REGISTERS.len() {
            self.integers += 1;
        } else {
            self.spill(8);
        }
    }

    /// Both halves of an `i128` go to registers or both to the stack, and
    /// either way they use up two registers.
    fn integer_pair(&mut self) {
        if self.integers + 2 > INTEGER_REGISTERS.len() {
            self.spill(16);
        }
        self.integers += 2;
    }

    fn vector(&mut self, bytes: u32) {
        if self.vectors < VECTOR_REGISTERS {
            self.vectors += 1;
        } else {
            self.spill(bytes.max(8));
        }
    }

    fn spill(&mut self, size: u32) {
        self.stack = self.stack.next_multiple_of(size) + size;
    }
}

/// Where a pointer appended after `params` arrives.
pub(crate) fn appended_pointer(params: &[AbiParam]) -> ThunkCallee {
    let mut taken = Taken::default();
    for param in params {
        taken.assign(param);
    }
    match INTEGER_REGISTERS.get(taken.integers) {
        Some(register) => ThunkCallee::Register(*register),
        None => ThunkCallee::Stack(taken.stack.next_multiple_of(8)),
    }
}
