//! Bitmask and reduction intrinsics.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};

use super::{Intrinsic, Val};
use super::{
    Lane, Lowered, Lowerer, Registers, ensure, first_register, lane_integer_type, read_lane,
    register_type,
};

impl Lowerer<'_> {
    pub(super) fn simd_bitmask(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let shape = self.argument_shape(call, 0)?;
        let vector = self.registers(call, 0, shape)?;
        let dest = register_type(self.layout_of(call.dest)?)?;
        ensure(dest.is_int() && dest.bits() == self.lane_count(vector))?;
        let lane_ty = lane_integer_type(self.type_of(first_register(vector)).lane_type().bits())?;
        let acc = self.bitmask_accumulated(vector, lane_ty)?;
        Ok(Val::Scalar(self.narrowed_mask(acc, dest)))
    }

    fn bitmask_accumulated(&mut self, vector: Registers, lane_ty: Type) -> Lowered<Value> {
        let mut acc = self.builder.ins().iconst(types::I64, 0);
        for index in 0..self.lane_count(vector) {
            let lane = self.locate(vector, index)?;
            acc = self.bitmask_lane(lane, lane_ty, index, acc)?;
        }
        Ok(acc)
    }

    fn bitmask_lane(
        &mut self,
        lane: Lane,
        lane_ty: Type,
        position: u32,
        acc: Value,
    ) -> Lowered<Value> {
        let lane = read_lane(&mut self.builder, lane.register, lane.index)?;
        let integer = self.retype(lane, lane_ty);
        let top = self
            .builder
            .ins()
            .iconst(lane_ty, i64::from(lane_ty.bits() - 1));
        let sign_bit = self.builder.ins().ushr(integer, top);
        let wide = self.widened_i64(sign_bit, lane_ty);
        let shift = self.builder.ins().iconst(types::I64, i64::from(position));
        let placed = self.builder.ins().ishl(wide, shift);
        Ok(self.builder.ins().bor(acc, placed))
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
        let shape = self.argument_shape(call, 0)?;
        let vector = self.registers(call, 0, shape)?;
        let dest = register_type(self.layout_of(call.dest)?)?;
        ensure(dest == types::I8)?;
        let lane_ty = lane_integer_type(self.type_of(first_register(vector)).lane_type().bits())?;
        let result = self.reduce_accumulated(vector, lane_ty)?;
        Ok(Val::Scalar(result))
    }

    fn reduce_accumulated(&mut self, vector: Registers, lane_ty: Type) -> Lowered<Value> {
        let mut acc = self.builder.ins().iconst(types::I8, 1);
        for index in 0..self.lane_count(vector) {
            let lane = self.locate(vector, index)?;
            acc = self.reduce_lane(lane, lane_ty, acc)?;
        }
        Ok(acc)
    }

    fn reduce_lane(&mut self, lane: Lane, lane_ty: Type, acc: Value) -> Lowered<Value> {
        let lane = read_lane(&mut self.builder, lane.register, lane.index)?;
        let integer = self.retype(lane, lane_ty);
        let zero = self.builder.ins().iconst(lane_ty, 0);
        let nonzero = self.builder.ins().icmp(IntCC::NotEqual, integer, zero);
        Ok(self.builder.ins().band(acc, nonzero))
    }
}
