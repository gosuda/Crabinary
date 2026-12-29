//! Floating-point intrinsics, with target C runtime calls for library math.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::mir::Operand;

use super::builtins::{Handler, arithmetic, runtime};
use super::{Lowered, Lowerer};

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("sqrtf32", square_root),
    ("sqrtf64", square_root),
    ("floorf32", floor),
    ("floorf64", floor),
    ("ceilf32", ceiling),
    ("ceilf64", ceiling),
    ("truncf32", truncate),
    ("truncf64", truncate),
    ("round_ties_even_f32", nearest),
    ("round_ties_even_f64", nearest),
    ("fabs", absolute),
    ("copysignf32", copy_sign),
    ("copysignf64", copy_sign),
    ("fmaf32", fused),
    ("fmaf64", fused),
    ("minimum_number_nsz_f32", min_number),
    ("minimum_number_nsz_f64", min_number),
    ("maximum_number_nsz_f32", max_number),
    ("maximum_number_nsz_f64", max_number),
    ("sin", |lowerer, args| {
        libm_unary(lowerer, args, ["sinf", "sin"])
    }),
    ("cos", |lowerer, args| {
        libm_unary(lowerer, args, ["cosf", "cos"])
    }),
    ("exp", |lowerer, args| {
        libm_unary(lowerer, args, ["expf", "exp"])
    }),
    ("exp2", |lowerer, args| {
        libm_unary(lowerer, args, ["exp2f", "exp2"])
    }),
    ("log", |lowerer, args| {
        libm_unary(lowerer, args, ["logf", "log"])
    }),
    ("log10", |lowerer, args| {
        libm_unary(lowerer, args, ["log10f", "log10"])
    }),
    ("log2", |lowerer, args| {
        libm_unary(lowerer, args, ["log2f", "log2"])
    }),
    ("roundf32", round),
    ("roundf64", round),
    ("powf32", power),
    ("powf64", power),
    ("minimumf32", minimum),
    ("minimumf64", minimum),
    ("maximumf32", maximum),
    ("maximumf64", maximum),
];

fn float(lowerer: &mut Lowerer<'_>, operand: &Operand) -> Lowered<Value> {
    let value = lowerer.operand(operand)?;
    if !matches!(lowerer.type_of(value), types::F32 | types::F64) {
        return Err(arithmetic());
    }
    Ok(value)
}

fn unary(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [arg] = args else {
        return Err(arithmetic());
    };
    float(lowerer, arg)
}

fn pair(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<[Value; 2]> {
    let [left, right] = args else {
        return Err(arithmetic());
    };
    let lhs = float(lowerer, left)?;
    let rhs = lowerer.typed_operand(right, lowerer.type_of(lhs))?;
    Ok([lhs, rhs])
}

fn square_root(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    Ok(lowerer.builder.ins().sqrt(value))
}

fn floor(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    Ok(lowerer.builder.ins().floor(value))
}

fn ceiling(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    Ok(lowerer.builder.ins().ceil(value))
}

fn truncate(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    Ok(lowerer.builder.ins().trunc(value))
}

fn nearest(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    Ok(lowerer.builder.ins().nearest(value))
}

fn absolute(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    Ok(lowerer.builder.ins().fabs(value))
}

fn copy_sign(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [value, sign] = pair(lowerer, args)?;
    Ok(lowerer.builder.ins().fcopysign(value, sign))
}

fn fused(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [a, b, c] = args else {
        return Err(arithmetic());
    };
    let a = float(lowerer, a)?;
    let ty = lowerer.type_of(a);
    let b = lowerer.typed_operand(b, ty)?;
    let c = lowerer.typed_operand(c, ty)?;
    Ok(lowerer.builder.ins().fma(a, b, c))
}

fn minimum(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [a, b] = pair(lowerer, args)?;
    Ok(lowerer.builder.ins().fmin(a, b))
}

fn maximum(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    let [a, b] = pair(lowerer, args)?;
    Ok(lowerer.builder.ins().fmax(a, b))
}

fn libm_name(ty: Type, names: [&'static str; 2]) -> &'static str {
    names[usize::from(ty == types::F64)]
}

fn libm_unary(
    lowerer: &mut Lowerer<'_>,
    args: &[Operand],
    names: [&'static str; 2],
) -> Lowered<Value> {
    let value = unary(lowerer, args)?;
    let ty = lowerer.type_of(value);
    runtime(lowerer, libm_name(ty, names), [value], ty)
}

fn libm_binary(
    lowerer: &mut Lowerer<'_>,
    args: &[Operand],
    names: [&'static str; 2],
) -> Lowered<Value> {
    let values = pair(lowerer, args)?;
    let ty = lowerer.type_of(values[0]);
    runtime(lowerer, libm_name(ty, names), values, ty)
}

fn round(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    libm_unary(lowerer, args, ["roundf", "round"])
}

fn power(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    libm_binary(lowerer, args, ["powf", "pow"])
}

fn min_number(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    libm_binary(lowerer, args, ["fminf", "fmin"])
}

fn max_number(lowerer: &mut Lowerer<'_>, args: &[Operand]) -> Lowered<Value> {
    libm_binary(lowerer, args, ["fmaxf", "fmax"])
}
