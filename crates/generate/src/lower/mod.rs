//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//!
//! Unaddressed primitive scalar locals map to SSA variables of their exact
//! width, while addressed, projected, `ScalarPair` and sized memory locals use
//! explicit Cranelift stack slots. A construct without a lowering returns the
//! capability that owns it, or `generate.unknown` (D45). Calls are lowered
//! only when they cannot unwind, because no unwind rows are written.

mod aggregate;
mod apple;
mod arithmetic;
mod bulk;
mod cast;
mod compiler_rt;
mod discriminant;
mod index;
mod locals;
mod memory;
mod place;
mod target_format;
mod target_isa;
mod terminator;
mod unit;
mod value;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{
    Block, Function, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind, Type,
    UserFuncName, Value, types,
};
use cranelift_codegen::isa::{CallConv, TargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;
use instance::layout::{Layout, LayoutId, Repr, Scalar, Tail};
use instance::mir::{LocalId, Operand, Place, Statement, StatementKind};
use instance::record::InstanceBody;
use receipt::capability::{Capability, capability_for_generate_construct};

use self::target_format::CompilationTarget;
pub(crate) use self::target_format::format_for_triple;
use crate::abi::{CallSignature, Passing};
use crate::record::CodeRecord;

/// The result of a lowering step: the capability that owns the construct.
pub(crate) type Lowered<T> = Result<T, Capability>;

/// The capability of a construct with no lowering in this crate.
pub(crate) fn unsupported() -> Capability {
    capability_for_generate_construct("unknown")
}

/// The Cranelift register type of one primitive scalar.
pub(super) fn scalar_value_type(scalar: Scalar) -> Lowered<Type> {
    Ok(match scalar {
        Scalar::Int { bits: 8, .. } => types::I8,
        Scalar::Int { bits: 16, .. } => types::I16,
        Scalar::Int { bits: 32, .. } => types::I32,
        Scalar::Int { bits: 64, .. } | Scalar::Pointer => types::I64,
        Scalar::Int { bits: 128, .. } => types::I128,
        Scalar::Float { bits: 32 } => types::F32,
        Scalar::Float { bits: 64 } => types::F64,
        Scalar::Int { .. } | Scalar::Float { .. } => return Err(unsupported()),
    })
}

/// The register type of a scalar layout, or `None` for any other layout.
pub(crate) fn scalar_type(layout: &Layout) -> Lowered<Option<Type>> {
    match layout.repr {
        Repr::Scalar(scalar) => scalar_value_type(scalar).map(Some),
        Repr::ScalarPair(first, second) => {
            scalar_value_type(first)?;
            scalar_value_type(second)?;
            Ok(None)
        }
        Repr::Memory(_) | Repr::Vector { .. } => Ok(None),
    }
}

/// How one MIR local is represented in Cranelift IR.
#[derive(Clone, Copy)]
pub(super) enum LocalStorage {
    ZeroSized,
    Var(Variable),
    Slot(StackSlot),
}

/// The state of lowering one function.
struct Lowerer<'a> {
    builder: FunctionBuilder<'a>,
    body: &'a Body,
    abis: AbiRecords,
    code: &'a Code,
    locals: Vec<LocalStorage>,
    blocks: Vec<LocalBlock>,
    ret: Passing,
    default_call_conv: CallConv,
    windows_x86_64_compiler_rt: bool,
}
