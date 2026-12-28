//! Function-entry parameter binding, including hidden struct-return pointers.

use cranelift_codegen::ir::{Block, Type, Value};
use instance::mir::{LocalId, Place};

use super::{LocalStorage, Lowered, Lowerer, cast_abi, memory, unsupported};
use crate::abi::{CallSignature, Passing};

pub(super) fn define_params(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    entry: Block,
) -> Lowered<()> {
    let mut params = lowerer.builder.block_params(entry).to_vec().into_iter();
    if matches!(signature.ret, Passing::Indirect { .. }) {
        define_indirect_return(lowerer, &mut params)?;
    }
    for (index, passing) in signature.args.iter().copied().enumerate() {
        define_param(lowerer, &mut params, index, passing)?;
    }
    Ok(())
}

fn define_param(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
    passing: Passing,
) -> Lowered<()> {
    match passing {
        Passing::Ignore => Ok(()),
        Passing::Promoted { .. } => Err(unsupported()),
        Passing::One(ty) => {
            let value = params.next().ok_or_else(unsupported)?;
            lowerer.define_local(index + 1, value, ty)
        }
        Passing::Pair(first_ty, second_ty) => {
            define_pair_param(lowerer, params, index, (first_ty, second_ty))
        }
        Passing::Cast(plan) => define_cast_param(lowerer, params, index, plan),
        Passing::Indirect { .. } | Passing::StackArgument { .. } => {
            define_indirect_param(lowerer, params, index)
        }
    }
}

fn define_pair_param(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
    types: (Type, Type),
) -> Lowered<()> {
    let first = params.next().ok_or_else(unsupported)?;
    let second = params.next().ok_or_else(unsupported)?;
    let local = u32::try_from(index + 1).map_err(|_| unsupported())?;
    let target = Place {
        local: LocalId(local),
        projection: Vec::new(),
    };
    memory::write_pair_place(lowerer, &target, (first, second), types)
}

fn define_cast_param(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
    plan: crate::abi::CastPlan,
) -> Lowered<()> {
    let padding = usize::try_from(plan.register_padding()).map_err(|_| unsupported())?;
    let padding_values = params.by_ref().take(padding).count();
    if padding_values != padding {
        return Err(unsupported());
    }
    let values: Vec<Value> = params.by_ref().take(plan.piece_count()).collect();
    let local = u32::try_from(index + 1).map_err(|_| unsupported())?;
    let target = Place {
        local: LocalId(local),
        projection: Vec::new(),
    };
    cast_abi::store_piece_place(lowerer, &target, plan, &values)
}

fn define_indirect_param(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
) -> Lowered<()> {
    bind_external_local(lowerer, params, index + 1)
}

fn define_indirect_return(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
) -> Lowered<()> {
    bind_external_local(lowerer, params, 0)
}

fn bind_external_local(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
) -> Lowered<()> {
    let source = params.next().ok_or_else(unsupported)?;
    let storage = lowerer.locals.get_mut(index).ok_or_else(unsupported)?;
    if !matches!(storage, LocalStorage::ZeroSized) {
        return Err(unsupported());
    }
    *storage = LocalStorage::External(source);
    Ok(())
}

pub(super) fn indirect_memory_local(signature: &CallSignature, local_index: usize) -> bool {
    if local_index == 0 {
        return matches!(signature.ret, Passing::Indirect { .. });
    }
    signature.args.get(local_index - 1).is_some_and(|passing| {
        matches!(
            passing,
            Passing::Indirect { .. } | Passing::StackArgument { .. }
        )
    })
}
