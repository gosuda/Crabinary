//! 128-bit SIMD intrinsics.

use cranelift_codegen::ir::{
    Endianness, InstBuilder, MemFlagsData, Type, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use instance::constant::{ConstScalar, ConstValue};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::intrinsic::{Handler, Intrinsic};
use super::memory::Val;
use super::{Lowered, Lowerer, ensure, register_type, unsupported};

#[derive(Clone, Copy)]
enum Lanewise {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
}

/// One lanewise comparison as its signed, unsigned and float conditions.
#[derive(Clone, Copy)]
struct Comparison(IntCC, IntCC, FloatCC);

/// Which of two lanes an integer minimum or maximum keeps.
#[derive(Clone, Copy)]
enum Extremum {
    Min,
    Max,
}

/// Whether integer lanes compare signed.
#[derive(Clone, Copy)]
enum LaneSign {
    Signed,
    Unsigned,
}

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("simd_add", |lowerer, call| {
        lowerer.lanewise(call, Lanewise::Add)
    }),
    ("simd_sub", |lowerer, call| {
        lowerer.lanewise(call, Lanewise::Sub)
    }),
    ("simd_mul", |lowerer, call| {
        lowerer.lanewise(call, Lanewise::Mul)
    }),
    ("simd_and", |lowerer, call| {
        lowerer.lanewise(call, Lanewise::And)
    }),
    ("simd_or", |lowerer, call| {
        lowerer.lanewise(call, Lanewise::Or)
    }),
    ("simd_xor", |lowerer, call| {
        lowerer.lanewise(call, Lanewise::Xor)
    }),
    ("simd_extract", |lowerer, call| lowerer.extract(call)),
    ("simd_insert", |lowerer, call| lowerer.insert(call)),
    ("simd_splat", |lowerer, call| lowerer.splat(call)),
    ("simd_bitmask", |lowerer, call| lowerer.simd_bitmask(call)),
    ("simd_reduce_all", |lowerer, call| lowerer.reduce_all(call)),
    ("simd_eq", |lowerer, call| {
        lowerer.compare_lanes(call, Comparison(IntCC::Equal, IntCC::Equal, FloatCC::Equal))
    }),
    ("simd_ne", |lowerer, call| {
        lowerer.compare_lanes(
            call,
            Comparison(IntCC::NotEqual, IntCC::NotEqual, FloatCC::NotEqual),
        )
    }),
    ("simd_lt", |lowerer, call| {
        lowerer.compare_lanes(
            call,
            Comparison(
                IntCC::SignedLessThan,
                IntCC::UnsignedLessThan,
                FloatCC::LessThan,
            ),
        )
    }),
    ("simd_le", |lowerer, call| {
        lowerer.compare_lanes(
            call,
            Comparison(
                IntCC::SignedLessThanOrEqual,
                IntCC::UnsignedLessThanOrEqual,
                FloatCC::LessThanOrEqual,
            ),
        )
    }),
    ("simd_gt", |lowerer, call| {
        lowerer.compare_lanes(
            call,
            Comparison(
                IntCC::SignedGreaterThan,
                IntCC::UnsignedGreaterThan,
                FloatCC::GreaterThan,
            ),
        )
    }),
    ("simd_ge", |lowerer, call| {
        lowerer.compare_lanes(
            call,
            Comparison(
                IntCC::SignedGreaterThanOrEqual,
                IntCC::UnsignedGreaterThanOrEqual,
                FloatCC::GreaterThanOrEqual,
            ),
        )
    }),
    ("simd_select", |lowerer, call| lowerer.select_lanes(call)),
    ("simd_neg", |lowerer, call| lowerer.negate_lanes(call)),
    ("simd_imax", |lowerer, call| {
        lowerer.extremum_lanes(call, Extremum::Max)
    }),
    ("simd_imin", |lowerer, call| {
        lowerer.extremum_lanes(call, Extremum::Min)
    }),
];

impl Lowerer<'_> {
    fn vector_argument(&mut self, call: &Intrinsic<'_>, index: usize) -> Lowered<Value> {
        let value = self.scalar_argument(call, index)?;
        ensure(self.type_of(value).is_vector())?;
        Ok(value)
    }

    /// The first two vector arguments, of one register type.
    fn vector_pair(&mut self, call: &Intrinsic<'_>) -> Lowered<(Value, Value)> {
        let left = self.vector_argument(call, 0)?;
        let right = self.vector_argument(call, 1)?;
        ensure(self.type_of(left) == self.type_of(right))?;
        Ok((left, right))
    }

    fn lanewise(&mut self, call: &Intrinsic<'_>, op: Lanewise) -> Lowered<Val> {
        let (left, right) = self.vector_pair(call)?;
        let float = self.type_of(left).lane_type().is_float();
        let result = if float {
            self.float_lanes(op, left, right)?
        } else {
            self.integer_lanes(op, left, right)
        };
        Ok(Val::Scalar(result))
    }

    /// How the integer lanes of the first argument compare.
    fn lane_sign(&self, call: &Intrinsic<'_>) -> Lowered<LaneSign> {
        let operand = call.args.first().ok_or_else(unsupported)?;
        let id = self.operand_layout(operand)?;
        match &self.layout(id)?.repr {
            Repr::Vector {
                element: Scalar::Int { signed, .. },
                ..
            } => Ok(if *signed {
                LaneSign::Signed
            } else {
                LaneSign::Unsigned
            }),
            Repr::Vector { .. } => Ok(LaneSign::Unsigned),
            _ => Err(unsupported()),
        }
    }

    /// A lane mask of all ones where the comparison holds.
    fn compare_lanes(&mut self, call: &Intrinsic<'_>, comparison: Comparison) -> Lowered<Val> {
        let (left, right) = self.vector_pair(call)?;
        let mask = self.comparison_mask(call, comparison, (left, right))?;
        let ty = register_type(self.layout(call.dest)?)?;
        ensure(ty.bits() == self.type_of(mask).bits())?;
        Ok(Val::Scalar(self.retype(mask, ty)))
    }

    fn comparison_mask(
        &mut self,
        call: &Intrinsic<'_>,
        Comparison(signed, unsigned, float): Comparison,
        (left, right): (Value, Value),
    ) -> Lowered<Value> {
        if self.type_of(left).lane_type().is_float() {
            return Ok(self.builder.ins().fcmp(float, left, right));
        }
        let code = match self.lane_sign(call)? {
            LaneSign::Signed => signed,
            LaneSign::Unsigned => unsigned,
        };
        Ok(self.builder.ins().icmp(code, left, right))
    }

    /// Reinterprets a vector register as another lane shape.
    fn retype(&mut self, value: Value, ty: cranelift_codegen::ir::Type) -> Value {
        if self.type_of(value) == ty {
            value
        } else {
            let flags = MemFlagsData::new().with_endianness(Endianness::Little);
            self.builder.ins().bitcast(ty, flags, value)
        }
    }

    fn select_lanes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let mask = self.vector_argument(call, 0)?;
        let a = self.vector_argument(call, 1)?;
        let b = self.vector_argument(call, 2)?;
        let ty = self.type_of(a);
        ensure(
            ty == self.type_of(b)
                && self.type_of(mask).bits() == ty.bits()
                && self.type_of(mask).lane_count() == ty.lane_count(),
        )?;
        let mask = self.retype(mask, ty);
        Ok(Val::Scalar(self.builder.ins().bitselect(mask, a, b)))
    }

    fn negate_lanes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let value = self.vector_argument(call, 0)?;
        let result = if self.type_of(value).lane_type().is_float() {
            self.builder.ins().fneg(value)
        } else {
            self.builder.ins().ineg(value)
        };
        Ok(Val::Scalar(result))
    }

    fn extremum_lanes(&mut self, call: &Intrinsic<'_>, kind: Extremum) -> Lowered<Val> {
        let (left, right) = self.vector_pair(call)?;
        let lane = self.type_of(left).lane_type();
        ensure(!lane.is_float() && lane.bits() <= 32)?;
        let sign = self.lane_sign(call)?;
        Ok(Val::Scalar(self.integer_extremum(
            (kind, sign),
            left,
            right,
        )))
    }

    fn integer_extremum(&mut self, pick: (Extremum, LaneSign), left: Value, right: Value) -> Value {
        match pick {
            (Extremum::Max, LaneSign::Signed) => self.builder.ins().smax(left, right),
            (Extremum::Max, LaneSign::Unsigned) => self.builder.ins().umax(left, right),
            (Extremum::Min, LaneSign::Signed) => self.builder.ins().smin(left, right),
            (Extremum::Min, LaneSign::Unsigned) => self.builder.ins().umin(left, right),
        }
    }

    fn integer_lanes(&mut self, op: Lanewise, left: Value, right: Value) -> Value {
        match op {
            Lanewise::Add => self.builder.ins().iadd(left, right),
            Lanewise::Sub => self.builder.ins().isub(left, right),
            Lanewise::Mul => self.builder.ins().imul(left, right),
            Lanewise::And => self.builder.ins().band(left, right),
            Lanewise::Or => self.builder.ins().bor(left, right),
            Lanewise::Xor => self.builder.ins().bxor(left, right),
        }
    }

    fn float_lanes(&mut self, op: Lanewise, left: Value, right: Value) -> Lowered<Value> {
        match op {
            Lanewise::Add => Ok(self.builder.ins().fadd(left, right)),
            Lanewise::Sub => Ok(self.builder.ins().fsub(left, right)),
            Lanewise::Mul => Ok(self.builder.ins().fmul(left, right)),
            Lanewise::And | Lanewise::Or | Lanewise::Xor => Err(unsupported()),
        }
    }

    /// The constant lane index of an extract or insert.
    fn lane(&self, operand: &Operand, vector: Value) -> Lowered<u8> {
        let Operand::Constant(id) = operand else {
            return Err(unsupported());
        };
        let constant = self.body.constant(*id).ok_or_else(unsupported)?;
        let ConstValue::Scalar(ConstScalar::Int(bits)) = constant.value else {
            return Err(unsupported());
        };
        let lane = u8::try_from(bits).map_err(|_| unsupported())?;
        ensure(u32::from(lane) < self.type_of(vector).lane_count())?;
        Ok(lane)
    }

    fn extract(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let vector = self.vector_argument(call, 0)?;
        let index = call.args.get(1).ok_or_else(unsupported)?;
        let lane = self.lane(index, vector)?;
        ensure(register_type(self.layout(call.dest)?)? == self.type_of(vector).lane_type())?;
        Ok(Val::Scalar(self.builder.ins().extractlane(vector, lane)))
    }

    fn insert(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let vector = self.vector_argument(call, 0)?;
        let index = call.args.get(1).ok_or_else(unsupported)?;
        let lane = self.lane(index, vector)?;
        let value = self.scalar_argument(call, 2)?;
        ensure(self.type_of(value) == self.type_of(vector).lane_type())?;
        Ok(Val::Scalar(
            self.builder.ins().insertlane(vector, value, lane),
        ))
    }

    fn splat(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let value = self.scalar_argument(call, 0)?;
        let ty = register_type(self.layout(call.dest)?)?;
        ensure(ty.is_vector() && ty.lane_type() == self.type_of(value))?;
        Ok(Val::Scalar(self.builder.ins().splat(ty, value)))
    }
    fn simd_bitmask(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let vector = self.vector_argument(call, 0)?;
        let dest = register_type(self.layout(call.dest)?)?;
        let lanes = self.type_of(vector).lane_count();
        ensure(dest.is_int() && dest.bits() == lanes)?;
        let lane_ty = lane_integer_type(self.type_of(vector).lane_type().bits())?;
        let acc = self.bitmask_accumulated(vector, lane_ty, lanes)?;
        Ok(Val::Scalar(self.narrowed_mask(acc, dest)))
    }
    fn bitmask_accumulated(&mut self, vector: Value, lane_ty: Type, lanes: u32) -> Lowered<Value> {
        let mut acc = self.iconst(types::I64, 0);
        for index in 0..lanes {
            let lane = u8::try_from(index).map_err(|_| unsupported())?;
            acc = self.bitmask_lane(vector, lane_ty, lane, acc);
        }
        Ok(acc)
    }

    fn bitmask_lane(&mut self, vector: Value, lane_ty: Type, index: u8, acc: Value) -> Value {
        let lane = self.builder.ins().extractlane(vector, index);
        let integer = self.retype(lane, lane_ty);
        let top = self.iconst(lane_ty, u64::from(lane_ty.bits() - 1));
        let sign_bit = self.builder.ins().ushr(integer, top);
        let wide = self.widened_i64(sign_bit, lane_ty);
        let shift = self.iconst(types::I64, u64::from(index));
        let placed = self.builder.ins().ishl(wide, shift);
        self.builder.ins().bor(acc, placed)
    }

    fn widened_i64(&mut self, value: Value, from: Type) -> Value {
        if from == types::I64 {
            value
        } else {
            self.builder.ins().uextend(types::I64, value)
        }
    }

    fn narrowed_mask(&mut self, value: Value, dest: Type) -> Value {
        if dest == types::I64 {
            value
        } else {
            self.builder.ins().ireduce(dest, value)
        }
    }

    fn reduce_all(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let vector = self.vector_argument(call, 0)?;
        let dest = register_type(self.layout(call.dest)?)?;
        ensure(dest == types::I8)?;
        let lane_ty = lane_integer_type(self.type_of(vector).lane_type().bits())?;
        let lanes = self.type_of(vector).lane_count();
        let result = self.reduce_accumulated(vector, lane_ty, lanes)?;
        Ok(Val::Scalar(result))
    }

    fn reduce_accumulated(&mut self, vector: Value, lane_ty: Type, lanes: u32) -> Lowered<Value> {
        let mut acc = self.iconst(types::I8, 1);
        for index in 0..lanes {
            let lane = u8::try_from(index).map_err(|_| unsupported())?;
            acc = self.reduce_lane(vector, lane_ty, lane, acc);
        }
        Ok(acc)
    }

    fn reduce_lane(&mut self, vector: Value, lane_ty: Type, index: u8, acc: Value) -> Value {
        let lane = self.builder.ins().extractlane(vector, index);
        let integer = self.retype(lane, lane_ty);
        let zero = self.iconst(lane_ty, 0);
        let nonzero = self.builder.ins().icmp(IntCC::NotEqual, integer, zero);
        self.builder.ins().band(acc, nonzero)
    }
}

fn lane_integer_type(width: u32) -> Lowered<Type> {
    match width {
        8 => Ok(types::I8),
        16 => Ok(types::I16),
        32 => Ok(types::I32),
        64 => Ok(types::I64),
        _ => Err(unsupported()),
    }
}
