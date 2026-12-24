//! Float intrinsics.

use cranelift_codegen::ir::{AbiParam, InstBuilder, Value, types};
use cranelift_frontend::FunctionBuilder;

use super::intrinsic::{Handler, Intrinsic};
use super::memory::Val;
use super::{Lowered, Lowerer, ensure, unsupported};

type Unary = fn(&mut FunctionBuilder<'_>, Value) -> Value;

fn square_root(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    builder.ins().sqrt(value)
}

fn floor(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    builder.ins().floor(value)
}

fn ceiling(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    builder.ins().ceil(value)
}

fn truncate(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    builder.ins().trunc(value)
}

fn nearest(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    builder.ins().nearest(value)
}

fn absolute(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    builder.ins().fabs(value)
}

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("sqrtf32", |lowerer, call| {
        lowerer.float_unary(call, square_root)
    }),
    ("sqrtf64", |lowerer, call| {
        lowerer.float_unary(call, square_root)
    }),
    ("floorf32", |lowerer, call| lowerer.float_unary(call, floor)),
    ("floorf64", |lowerer, call| lowerer.float_unary(call, floor)),
    ("ceilf32", |lowerer, call| {
        lowerer.float_unary(call, ceiling)
    }),
    ("ceilf64", |lowerer, call| {
        lowerer.float_unary(call, ceiling)
    }),
    ("truncf32", |lowerer, call| {
        lowerer.float_unary(call, truncate)
    }),
    ("truncf64", |lowerer, call| {
        lowerer.float_unary(call, truncate)
    }),
    ("round_ties_even_f32", |lowerer, call| {
        lowerer.float_unary(call, nearest)
    }),
    ("round_ties_even_f64", |lowerer, call| {
        lowerer.float_unary(call, nearest)
    }),
    ("fabs", |lowerer, call| lowerer.float_unary(call, absolute)),
    ("copysignf32", |lowerer, call| lowerer.copy_sign(call)),
    ("copysignf64", |lowerer, call| lowerer.copy_sign(call)),
    ("fmaf32", |lowerer, call| lowerer.fused(call)),
    ("fmaf64", |lowerer, call| lowerer.fused(call)),
    ("minimum_number_nsz_f32", |lowerer, call| {
        lowerer.libm(call, "fminf")
    }),
    ("minimum_number_nsz_f64", |lowerer, call| {
        lowerer.libm(call, "fmin")
    }),
    ("maximum_number_nsz_f32", |lowerer, call| {
        lowerer.libm(call, "fmaxf")
    }),
    ("maximum_number_nsz_f64", |lowerer, call| {
        lowerer.libm(call, "fmax")
    }),
    ("sin", |lowerer, call| {
        lowerer.libm_unary(call, ["sinf", "sin"])
    }),
    ("cos", |lowerer, call| {
        lowerer.libm_unary(call, ["cosf", "cos"])
    }),
    ("exp", |lowerer, call| {
        lowerer.libm_unary(call, ["expf", "exp"])
    }),
    ("exp2", |lowerer, call| {
        lowerer.libm_unary(call, ["exp2f", "exp2"])
    }),
    ("log", |lowerer, call| {
        lowerer.libm_unary(call, ["logf", "log"])
    }),
    ("log10", |lowerer, call| {
        lowerer.libm_unary(call, ["log10f", "log10"])
    }),
    ("log2", |lowerer, call| {
        lowerer.libm_unary(call, ["log2f", "log2"])
    }),
    ("roundf32", |lowerer, call| {
        lowerer.libm_unary(call, ["roundf", "round"])
    }),
    ("roundf64", |lowerer, call| {
        lowerer.libm_unary(call, ["roundf", "round"])
    }),
    ("powf32", |lowerer, call| lowerer.libm(call, "powf")),
    ("powf64", |lowerer, call| lowerer.libm(call, "pow")),
    ("minimumf32", |lowerer, call| lowerer.minimum(call)),
    ("minimumf64", |lowerer, call| lowerer.minimum(call)),
    ("maximumf32", |lowerer, call| lowerer.maximum(call)),
    ("maximumf64", |lowerer, call| lowerer.maximum(call)),
];

impl Lowerer<'_> {
    fn float_argument(&mut self, call: &Intrinsic<'_>, index: usize) -> Lowered<Value> {
        let value = self.scalar_argument(call, index)?;
        ensure(self.type_of(value).is_float())?;
        Ok(value)
    }

    fn float_unary(&mut self, call: &Intrinsic<'_>, op: Unary) -> Lowered<Val> {
        let value = self.float_argument(call, 0)?;
        Ok(Val::Scalar(op(&mut self.builder, value)))
    }

    fn copy_sign(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let value = self.float_argument(call, 0)?;
        let sign = self.float_argument(call, 1)?;
        ensure(self.type_of(value) == self.type_of(sign))?;
        Ok(Val::Scalar(self.builder.ins().fcopysign(value, sign)))
    }

    fn fused(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let first = self.float_argument(call, 0)?;
        let second = self.float_argument(call, 1)?;
        let third = self.float_argument(call, 2)?;
        Ok(Val::Scalar(self.builder.ins().fma(first, second, third)))
    }

    fn libm(&mut self, call: &Intrinsic<'_>, routine: &'static str) -> Lowered<Val> {
        let first = self.float_argument(call, 0)?;
        let second = self.float_argument(call, 1)?;
        let param = AbiParam::new(self.type_of(first));
        let results = self.call_runtime(routine, &[param, param], &[param], &[first, second])?;
        results
            .first()
            .copied()
            .map(Val::Scalar)
            .ok_or_else(unsupported)
    }

    fn libm_unary(
        &mut self,
        call: &Intrinsic<'_>,
        [single, double]: [&'static str; 2],
    ) -> Lowered<Val> {
        let value = self.float_argument(call, 0)?;
        let ty = self.type_of(value);
        let name = if ty == types::F32 { single } else { double };
        let param = AbiParam::new(ty);
        let results = self.call_runtime(name, &[param], &[param], &[value])?;
        results
            .first()
            .copied()
            .map(Val::Scalar)
            .ok_or_else(unsupported)
    }

    fn float_pair(&mut self, call: &Intrinsic<'_>) -> Lowered<(Value, Value)> {
        let first = self.float_argument(call, 0)?;
        let second = self.float_argument(call, 1)?;
        ensure(self.type_of(first) == self.type_of(second))?;
        Ok((first, second))
    }

    fn minimum(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (first, second) = self.float_pair(call)?;
        Ok(Val::Scalar(self.builder.ins().fmin(first, second)))
    }

    fn maximum(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (first, second) = self.float_pair(call)?;
        Ok(Val::Scalar(self.builder.ins().fmax(first, second)))
    }
}
