//! Outgoing call argument marshaling and fixed-stack argument copying.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::abi::Extension;
use instance::layout::LayoutId;
use instance::mir::Operand;

use super::super::{
    Lowered, Lowerer, cast_abi, memory, place, temporary_memory_address, unsupported,
};
use super::CallSite;
use crate::abi::{CallSignature, Passing};

pub(super) fn checked_call_values(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    site: &CallSite<'_>,
) -> Lowered<Vec<Value>> {
    if site.args.len() != signature.args.len() {
        return Err(unsupported());
    }
    let hidden_return = usize::from(matches!(signature.ret, Passing::Indirect { .. }));
    let mut values = Vec::with_capacity(signature.signature.params.len());
    if hidden_return == 1 {
        let destination = place::expect_memory_place(lowerer, site.destination)?;
        values.push(destination);
    }
    for (operand, passing) in site.args.iter().zip(&signature.args) {
        push_call_value(lowerer, &mut values, *passing, operand)?;
    }
    Ok(values)
}

fn push_call_value(
    lowerer: &mut Lowerer<'_>,
    values: &mut Vec<Value>,
    passing: Passing,
    operand: &Operand,
) -> Lowered<()> {
    match passing {
        Passing::Ignore => {}
        Passing::One(ty) => values.push(lowerer.typed_operand(operand, ty)?),
        Passing::Promoted {
            from,
            to,
            extension,
        } => {
            let value = lowerer.typed_operand(operand, from)?;
            let widened = promote(lowerer, value, to, extension);
            values.push(widened);
        }
        Passing::Pair(first_ty, second_ty) => {
            let pair = memory::read_pair_operand(lowerer, operand, (first_ty, second_ty))?;
            values.push(pair.0);
            values.push(pair.1);
        }
        Passing::Cast(..) | Passing::Indirect { .. } | Passing::StackArgument { .. } => {
            push_memory_call_value(lowerer, values, passing, operand)?;
        }
    }
    Ok(())
}

fn promote(lowerer: &mut Lowerer<'_>, value: Value, to: Type, extension: Extension) -> Value {
    if to.is_float() {
        lowerer.builder.ins().fpromote(to, value)
    } else if extension == Extension::Sign {
        lowerer.builder.ins().sextend(to, value)
    } else {
        lowerer.builder.ins().uextend(to, value)
    }
}

fn push_memory_call_value(
    lowerer: &mut Lowerer<'_>,
    values: &mut Vec<Value>,
    passing: Passing,
    operand: &Operand,
) -> Lowered<()> {
    match passing {
        Passing::Cast(plan) => {
            for _ in 0..plan.register_padding() {
                values.push(lowerer.builder.ins().iconst(types::I64, 0));
            }
            values.extend(cast_abi::operand_piece_values(lowerer, plan, operand)?);
        }
        Passing::Indirect { layout } => push_indirect_call_value(lowerer, values, layout, operand)?,
        Passing::StackArgument { layout, copy_size } => {
            push_stack_call_value(lowerer, values, layout, copy_size, operand)?;
        }
        _ => return Err(unsupported()),
    }
    Ok(())
}

fn push_indirect_call_value(
    lowerer: &mut Lowerer<'_>,
    values: &mut Vec<Value>,
    layout: LayoutId,
    operand: &Operand,
) -> Lowered<()> {
    let address = indirect_temporary_address(lowerer, layout, None)?;
    memory::copy_operand_to_addr(lowerer, address, operand, layout)?;
    values.push(address);
    Ok(())
}

fn push_stack_call_value(
    lowerer: &mut Lowerer<'_>,
    values: &mut Vec<Value>,
    layout: LayoutId,
    copy_size: u64,
    operand: &Operand,
) -> Lowered<()> {
    let address = indirect_temporary_address(lowerer, layout, Some(copy_size))?;
    memory::copy_operand_to_addr(lowerer, address, operand, layout)?;
    zero_stack_argument_tail(lowerer, address, layout, copy_size)?;
    values.push(address);
    Ok(())
}

fn zero_stack_argument_tail(
    lowerer: &mut Lowerer<'_>,
    address: Value,
    layout: LayoutId,
    copy_size: u64,
) -> Lowered<()> {
    let size = lowerer.layout_of(layout)?.size;
    if copy_size < size || copy_size - size >= 8 {
        return Err(unsupported());
    }
    let zero = lowerer.builder.ins().iconst(types::I8, 0);
    for cursor in size..copy_size {
        let offset = i32::try_from(cursor).map_err(|_| unsupported())?;
        lowerer.store_mem(zero, address, offset);
    }
    Ok(())
}

fn indirect_temporary_address(
    lowerer: &mut Lowerer<'_>,
    layout: LayoutId,
    copy_size: Option<u64>,
) -> Lowered<Value> {
    let indirect_layout = lowerer.layout_of(layout)?;
    let size = copy_size.unwrap_or(indirect_layout.size);
    temporary_memory_address(lowerer, size, indirect_layout.align)
}
