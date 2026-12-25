//! Cranelift register types of B5 layouts.

use cranelift_codegen::ir::{Type, types};
use instance::layout::{Layout, Repr, Scalar};

use super::{Lowered, ensure, unsupported};

/// The register type of a scalar. `f16` and `f128` have no lowering.
pub(crate) fn scalar_type(scalar: Scalar) -> Lowered<Type> {
    let ty = match scalar {
        Scalar::Pointer => Some(types::I64),
        Scalar::Bool => Some(types::I8),
        Scalar::Int { bits, .. } => Type::int(bits),
        Scalar::Float { bits: 32 } => Some(types::F32),
        Scalar::Float { bits: 64 } => Some(types::F64),
        Scalar::Float { .. } => None,
    };
    ty.ok_or_else(unsupported)
}

/// The type of a layout passed in one register: a scalar or a vector of at most 128 bits.
pub(crate) fn register_type(layout: &Layout) -> Lowered<Type> {
    match layout.repr {
        Repr::Scalar(scalar) => scalar_type(scalar),
        Repr::Vector { element, count } => vector_type(element, count),
        Repr::ScalarPair(..) | Repr::Memory(_) => Err(unsupported()),
    }
}

fn vector_type(element: Scalar, count: u64) -> Lowered<Type> {
    let lane = scalar_type(element)?;
    let count = u32::try_from(count).map_err(|_| unsupported())?;
    let ty = lane.by(count).ok_or_else(unsupported)?;
    ensure(ty.bits() <= 256)?;
    Ok(ty)
}

/// The two register types of a scalar pair and the offset of the second.
#[derive(Clone, Copy)]
pub(crate) struct PairTypes {
    pub(crate) first: Type,
    pub(crate) second: Type,
    pub(crate) offset: u64,
}

/// The second scalar sits at the first size rounded up to its own alignment.
pub(crate) fn pair_types(layout: &Layout) -> Lowered<PairTypes> {
    let Repr::ScalarPair(first, second) = layout.repr else {
        return Err(unsupported());
    };
    let first = scalar_type(first)?;
    let second = scalar_type(second)?;
    Ok(PairTypes {
        first,
        second,
        offset: u64::from(first.bytes()).next_multiple_of(u64::from(second.bytes())),
    })
}
