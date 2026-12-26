//! Bitmask and reduction intrinsics.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};

use super::super::intrinsic::Intrinsic;
use super::super::memory::Val;
use super::{Lowered, Lowerer, ensure, lane_integer_type, register_type, unsupported};

impl Lowerer<'_> {
    pub(super) fn simd_bitmask(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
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

    pub(super) fn reduce_all(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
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
