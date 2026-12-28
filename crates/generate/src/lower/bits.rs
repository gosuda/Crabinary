//! Integer bit operations and saturation.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::mir::Operand;

use super::builtins::{Handler, arithmetic};
use super::value::Signedness;
use super::{Lowered, Lowerer};

#[derive(Clone, Copy)]
enum Count {
    Population,
    Leading,
    Trailing,
}

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("rotate_left", rotate_left),
    ("rotate_right", rotate_right),
    ("unchecked_funnel_shl", funnel_left),
    ("unchecked_funnel_shr", funnel_right),
    ("ctpop", |lowerer, args| {
        count(lowerer, args, Count::Population)
    }),
    ("ctlz", leading),
    ("ctlz_nonzero", leading),
    ("cttz", trailing),
    ("cttz_nonzero", trailing),
    ("bswap", byte_swap),
    ("bitreverse", |lowerer, args| {
        let value = unary(lowerer, args)?;
        Ok(lowerer.builder.ins().bitrev(value))
    }),
    ("saturating_add", saturating_add),
    ("saturating_sub", saturating_sub),
    ("integer_min", integer_min),
    ("integer_max", integer_max),
];

fn integer(lowerer: &mut Lowerer<'_>, operand: &Operand) -> Lowered<Value> {
    let value = lowerer.operand(operand)?;
    if !lowerer.type_of(value).is_int() {
        return Err(arithmetic());
    }
    Ok(value)
}

fn unary(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [value] = args else {
        return Err(arithmetic());
    };
    integer(lowerer, value)
}

fn rotate_operands(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<(Value, Value)> {
    let [value, amount] = args else {
        return Err(arithmetic());
    };
    Ok((integer(lowerer, value)?, integer(lowerer, amount)?))
}

fn rotate_left(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let (value, amount) = rotate_operands(lowerer, args)?;
    Ok(lowerer.builder.ins().rotl(value, amount))
}

fn rotate_right(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let (value, amount) = rotate_operands(lowerer, args)?;
    Ok(lowerer.builder.ins().rotr(value, amount))
}

/// Split the carry shift into `1` and `width - 1 - shift` so that a zero
/// shift does not wrap a full-width shift back to zero.
fn funnel_operands(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<[Value; 4]> {
    let [high, low, shift] = args else {
        return Err(arithmetic());
    };
    let high = integer(lowerer, high)?;
    let ty = lowerer.type_of(high);
    let low = lowerer.typed_operand(low, ty)?;
    let shift = integer(lowerer, shift)?;
    let width = lowerer.int_constant(u128::from(ty.bits() - 1), lowerer.type_of(shift))?;
    let rest = lowerer.builder.ins().isub(width, shift);
    Ok([high, low, shift, rest])
}

fn funnel_left(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [high, low, shift, rest] = funnel_operands(lowerer, args)?;
    let upper = lowerer.builder.ins().ishl(high, shift);
    let carry = lowerer.builder.ins().ushr_imm_u(low, 1);
    let carry = lowerer.builder.ins().ushr(carry, rest);
    Ok(lowerer.builder.ins().bor(upper, carry))
}

fn funnel_right(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [high, low, shift, rest] = funnel_operands(lowerer, args)?;
    let lower = lowerer.builder.ins().ushr(low, shift);
    let carry = lowerer.builder.ins().ishl_imm_u(high, 1);
    let carry = lowerer.builder.ins().ishl(carry, rest);
    Ok(lowerer.builder.ins().bor(lower, carry))
}

fn leading(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    count(lowerer, args, Count::Leading)
}

fn trailing(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    count(lowerer, args, Count::Trailing)
}

fn count(lowerer: &mut Lowerer<'_>, args: &[Operand], kind: Count) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    if lowerer.type_of(value).bits() > 64 {
        return Err(arithmetic());
    }
    let result = match kind {
        Count::Population => lowerer.builder.ins().popcnt(value),
        Count::Leading => lowerer.builder.ins().clz(value),
        Count::Trailing => lowerer.builder.ins().ctz(value),
    };
    lowerer.resize_int(result, types::I32, Signedness::Unsigned)
}

fn byte_swap(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    if lowerer.type_of(value) == types::I8 {
        return Ok(value);
    }
    Ok(lowerer.builder.ins().bswap(value))
}

fn pair(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<(Signedness, Value, Value)> {
    let [left, right] = args else {
        return Err(arithmetic());
    };
    let sign = lowerer.operand_signedness(left)?;
    let lhs = integer(lowerer, left)?;
    let rhs = lowerer.typed_operand(right, lowerer.type_of(lhs))?;
    Ok((sign, lhs, rhs))
}

fn integer_min(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let (sign, lhs, rhs) = pair(lowerer, args)?;
    let cc = sign.pick(IntCC::SignedLessThan, IntCC::UnsignedLessThan);
    let less = lowerer.builder.ins().icmp(cc, lhs, rhs);
    Ok(lowerer.builder.ins().select(less, lhs, rhs))
}

fn integer_max(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let (sign, lhs, rhs) = pair(lowerer, args)?;
    let cc = sign.pick(IntCC::SignedGreaterThan, IntCC::UnsignedGreaterThan);
    let greater = lowerer.builder.ins().icmp(cc, lhs, rhs);
    Ok(lowerer.builder.ins().select(greater, lhs, rhs))
}

fn saturating_add(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let (sign, lhs, rhs) = pair(lowerer, args)?;
    let ((sum, overflow), limit) = match sign {
        Signedness::Signed => (
            lowerer.builder.ins().sadd_overflow(lhs, rhs),
            signed_limit(lowerer, lhs)?,
        ),
        Signedness::Unsigned => (
            lowerer.builder.ins().uadd_overflow(lhs, rhs),
            lowerer.int_constant(u128::MAX, lowerer.type_of(lhs))?,
        ),
    };
    Ok(lowerer.builder.ins().select(overflow, limit, sum))
}

fn saturating_sub(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let (sign, lhs, rhs) = pair(lowerer, args)?;
    let ((difference, overflow), limit) = match sign {
        Signedness::Signed => (
            lowerer.builder.ins().ssub_overflow(lhs, rhs),
            signed_limit(lowerer, lhs)?,
        ),
        Signedness::Unsigned => (
            lowerer.builder.ins().usub_overflow(lhs, rhs),
            lowerer.int_constant(0, lowerer.type_of(lhs))?,
        ),
    };
    Ok(lowerer.builder.ins().select(overflow, limit, difference))
}

fn signed_limit(lowerer: &mut Lowerer<'_>, lhs: Value) -> Lowered<Value> {
    let ty = lowerer.type_of(lhs);
    let sign_bit = 1_u128 << (ty.bits() - 1);
    let minimum = lowerer.int_constant(sign_bit, ty)?;
    let maximum = lowerer.int_constant(sign_bit - 1, ty)?;
    let zero = lowerer.int_constant(0, ty)?;
    let negative = lowerer.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
    Ok(lowerer.builder.ins().select(negative, minimum, maximum))
}
