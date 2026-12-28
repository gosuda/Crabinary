//! SIMD intrinsics over one 128-bit register or the registers of a wide vector.

use cranelift_codegen::ir::{
    InstBuilder, Type, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use instance::constant::{ConstScalar, ConstValue};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::{Lowered, Lowerer, unsupported};
pub(crate) use storage::register_type;
use storage::{Handler, Intrinsic, Registers, Val, ensure};
pub(super) use storage::{call, check_layout, constant, copy_operand};

mod reduction;
mod shift;
mod shuffle;
mod storage;
mod wide;
mod x86;

use wide::{
    Lane, MAX_REGISTERS, first_register, read_lane, reinterpret, replaced, vector_value, write_lane,
};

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

const HANDLERS: &[(&str, Handler)] = &[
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
    ("simd_shl", |lowerer, call| lowerer.shift_left(call)),
    ("simd_shr", |lowerer, call| lowerer.shift_right(call)),
    ("simd_extract", |lowerer, call| lowerer.extract(call)),
    ("simd_insert", |lowerer, call| lowerer.insert(call)),
    ("simd_splat", |lowerer, call| lowerer.splat(call)),
    ("simd_shuffle", |lowerer, call| lowerer.shuffle(call)),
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
        let value = self.operand(call.args.get(index).ok_or_else(unsupported)?)?;
        ensure(self.type_of(value).is_vector())?;
        Ok(value)
    }

    fn lanewise(&mut self, call: &Intrinsic<'_>, op: Lanewise) -> Lowered<Val> {
        let shape = self.dest_shape(call)?;
        let left = self.registers(call, 0, shape)?;
        let right = self.registers(call, 1, shape)?;
        self.per_register([left, right], |lowerer, [left, right]| {
            lowerer.lanewise_register(op, left, right)
        })
    }

    fn lanewise_register(&mut self, op: Lanewise, left: Value, right: Value) -> Lowered<Value> {
        ensure(self.type_of(left) == self.type_of(right))?;
        if self.type_of(left).lane_type().is_float() {
            self.float_lanes(op, left, right)
        } else {
            Ok(self.integer_lanes(op, left, right))
        }
    }

    /// How the integer lanes of the first argument compare.
    fn lane_sign(&self, call: &Intrinsic<'_>) -> Lowered<LaneSign> {
        let operand = call.args.first().ok_or_else(unsupported)?;
        let id = self.operand_layout(operand)?;
        match &self.layout_of(id)?.repr {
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
        let dest = self.dest_shape(call)?;
        let source = self.source_shape(call, dest)?;
        let ty = match dest {
            Some(shape) => shape.ty,
            None => self.layout_type(call.dest)?,
        };
        let left = self.registers(call, 0, source)?;
        let right = self.registers(call, 1, source)?;
        self.per_register([left, right], |lowerer, [left, right]| {
            lowerer.compare_register(call, comparison, ty, (left, right))
        })
    }

    fn compare_register(
        &mut self,
        call: &Intrinsic<'_>,
        comparison: Comparison,
        ty: Type,
        (left, right): (Value, Value),
    ) -> Lowered<Value> {
        ensure(self.type_of(left) == self.type_of(right))?;
        let mask = self.comparison_mask(call, comparison, (left, right))?;
        let found = self.type_of(mask);
        let ty = if found.is_vector() {
            ty
        } else {
            ty.lane_type()
        };
        ensure(ty.bits() == found.bits())?;
        Ok(self.retype(mask, ty))
    }

    fn comparison_mask(
        &mut self,
        call: &Intrinsic<'_>,
        Comparison(signed, unsigned, float): Comparison,
        (left, right): (Value, Value),
    ) -> Lowered<Value> {
        let operand = self.type_of(left);
        let holds = if operand.lane_type().is_float() {
            self.builder.ins().fcmp(float, left, right)
        } else {
            let code = match self.lane_sign(call)? {
                LaneSign::Signed => signed,
                LaneSign::Unsigned => unsigned,
            };
            self.builder.ins().icmp(code, left, right)
        };
        if operand.is_vector() {
            return Ok(holds);
        }
        let mask = lane_integer_type(operand.bits())?;
        Ok(self.builder.ins().bmask(mask, holds))
    }

    /// Reinterprets a vector register as another lane shape.
    fn retype(&mut self, value: Value, ty: Type) -> Value {
        reinterpret(&mut self.builder, value, ty)
    }

    fn select_lanes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let shape = self.dest_shape(call)?;
        let mask_shape = self.source_shape(call, shape)?;
        let mask = self.registers(call, 0, mask_shape)?;
        let a = self.registers(call, 1, shape)?;
        let b = self.registers(call, 2, shape)?;
        self.per_register([mask, a, b], |lowerer, [mask, a, b]| {
            lowerer.select_register(mask, a, b)
        })
    }

    fn select_register(&mut self, mask: Value, a: Value, b: Value) -> Lowered<Value> {
        let ty = self.type_of(a);
        ensure(
            ty == self.type_of(b)
                && self.type_of(mask).bits() == ty.bits()
                && self.type_of(mask).lane_count() == ty.lane_count(),
        )?;
        let bits = if ty.is_vector() {
            ty
        } else {
            lane_integer_type(ty.bits())?
        };
        let [mask, a, b] = [mask, a, b].map(|value| self.retype(value, bits));
        let selected = self.builder.ins().bitselect(mask, a, b);
        Ok(self.retype(selected, ty))
    }

    fn negate_lanes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let shape = self.dest_shape(call)?;
        let value = self.registers(call, 0, shape)?;
        self.per_register([value], |lowerer, [value]| {
            Ok(lowerer.negate_register(value))
        })
    }

    fn negate_register(&mut self, value: Value) -> Value {
        if self.type_of(value).lane_type().is_float() {
            return self.builder.ins().fneg(value);
        }
        self.builder.ins().ineg(value)
    }

    fn extremum_lanes(&mut self, call: &Intrinsic<'_>, kind: Extremum) -> Lowered<Val> {
        let shape = self.dest_shape(call)?;
        let left = self.registers(call, 0, shape)?;
        let right = self.registers(call, 1, shape)?;
        let sign = self.lane_sign(call)?;
        self.per_register([left, right], |lowerer, [left, right]| {
            lowerer.extremum_register((kind, sign), left, right)
        })
    }

    fn extremum_register(
        &mut self,
        pick: (Extremum, LaneSign),
        left: Value,
        right: Value,
    ) -> Lowered<Value> {
        ensure(self.type_of(left) == self.type_of(right))?;
        let lane = self.type_of(left).lane_type();
        ensure(!lane.is_float() && lane.bits() <= 32)?;
        Ok(self.integer_extremum(pick, left, right))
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
    fn lane(&self, operand: &Operand, vector: Registers) -> Lowered<Lane> {
        let Operand::Constant(id) = operand else {
            return Err(unsupported());
        };
        let constant = self.body.constant(*id).ok_or_else(unsupported)?;
        let ConstValue::Scalar(ConstScalar::Int(bits)) = constant.value else {
            return Err(unsupported());
        };
        let index = u32::try_from(bits).map_err(|_| unsupported())?;
        self.locate(vector, index)
    }

    fn extract(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let shape = self.argument_shape(call, 0)?;
        let vector = self.registers(call, 0, shape)?;
        let index = call.args.get(1).ok_or_else(unsupported)?;
        let lane = self.lane(index, vector)?;
        ensure(self.layout_type(call.dest)? == self.type_of(lane.register).lane_type())?;
        read_lane(&mut self.builder, lane.register, lane.index).map(Val::Scalar)
    }

    fn insert(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let shape = self.dest_shape(call)?;
        let vector = self.registers(call, 0, shape)?;
        let index = call.args.get(1).ok_or_else(unsupported)?;
        let lane = self.lane(index, vector)?;
        let value = self.operand(call.args.get(2).ok_or_else(unsupported)?)?;
        ensure(self.type_of(value) == self.type_of(lane.register).lane_type())?;
        let updated = write_lane(&mut self.builder, lane.register, value, lane.index)?;
        replaced(vector, lane, updated)
    }

    fn splat(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let value = self.operand(call.args.first().ok_or_else(unsupported)?)?;
        let (ty, count) = match self.dest_shape(call)? {
            Some(shape) => (shape.ty, shape.count),
            None => (self.layout_type(call.dest)?, 1),
        };
        ensure(ty.is_vector() && ty.lane_type() == self.type_of(value))?;
        let splat = self.splat_register(ty, value)?;
        vector_value(&[splat; MAX_REGISTERS][..count])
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
