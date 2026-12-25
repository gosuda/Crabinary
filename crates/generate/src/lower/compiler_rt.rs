//! Compiler-runtime conversion calls used by scalar lowering.

use cranelift_codegen::ir::condcodes::FloatCC;
use cranelift_codegen::ir::{
    AbiParam, Endianness, ExtFuncData, ExternalName, FuncRef, InstBuilder, MemFlagsData, Signature,
    StackSlotData, StackSlotKind, Type, UserExternalName, Value, types,
};

use super::value::Signedness;
use super::{Lowered, Lowerer, unsupported};

pub(super) const COMPILER_RT_NAMESPACE: u32 = 1;
const FLOATTI_SF: u32 = 0;
const FLOATTI_DF: u32 = 1;
const FLOATUNTI_SF: u32 = 2;
const FLOATUNTI_DF: u32 = 3;
const FIXSFTI: u32 = 4;
const FIXDFTI: u32 = 5;
const FIXUNSSFTI: u32 = 6;
const FIXUNSDFTI: u32 = 7;

pub(super) fn compiler_rt_symbol(index: u32) -> Option<&'static str> {
    match index {
        FLOATTI_SF => Some("__floattisf"),
        FLOATTI_DF => Some("__floattidf"),
        FLOATUNTI_SF => Some("__floatuntisf"),
        FLOATUNTI_DF => Some("__floatuntidf"),
        FIXSFTI => Some("__fixsfti"),
        FIXDFTI => Some("__fixdfti"),
        FIXUNSSFTI => Some("__fixunssfti"),
        FIXUNSDFTI => Some("__fixunsdfti"),
        _ => None,
    }
}

fn conversion_bounds(signedness: Signedness, ty: Type) -> Lowered<(u64, u64)> {
    match (signedness, ty) {
        (Signedness::Signed, types::F32) => Ok((0xff00_0000, 0x7eff_ffff)),
        (Signedness::Signed, types::F64) => Ok((0xc7e0_0000_0000_0000, 0x47df_ffff_ffff_ffff)),
        (Signedness::Unsigned, types::F32) => Ok((0, 0x7f7f_ffff)),
        (Signedness::Unsigned, types::F64) => Ok((0, 0x47ef_ffff_ffff_ffff)),
        _ => Err(unsupported()),
    }
}

fn conversion_extremes(signedness: Signedness) -> (u128, u128) {
    match signedness {
        Signedness::Signed => (1_u128 << 127, (1_u128 << 127) - 1),
        Signedness::Unsigned => (0, u128::MAX),
    }
}

impl Lowerer<'_> {
    pub(super) fn i128_to_float(
        &mut self,
        value: Value,
        to: Type,
        signedness: Signedness,
    ) -> Lowered<Value> {
        let index = match (signedness, to) {
            (Signedness::Signed, types::F32) => FLOATTI_SF,
            (Signedness::Signed, types::F64) => FLOATTI_DF,
            (Signedness::Unsigned, types::F32) => FLOATUNTI_SF,
            (Signedness::Unsigned, types::F64) => FLOATUNTI_DF,
            _ => return Err(unsupported()),
        };
        let (argument, argument_type) = self.compiler_rt_argument(value);
        let function = self.compiler_rt_function(index, argument_type, to);
        let call = self.builder.ins().call(function, &[argument]);
        self.builder
            .inst_results(call)
            .first()
            .copied()
            .ok_or_else(unsupported)
    }

    pub(super) fn float_to_i128(&mut self, value: Value, signedness: Signedness) -> Lowered<Value> {
        let from = self.type_of(value);
        let index = match (signedness, from) {
            (Signedness::Signed, types::F32) => FIXSFTI,
            (Signedness::Signed, types::F64) => FIXDFTI,
            (Signedness::Unsigned, types::F32) => FIXUNSSFTI,
            (Signedness::Unsigned, types::F64) => FIXUNSDFTI,
            _ => return Err(unsupported()),
        };
        let returned = if self.windows_x86_64_compiler_rt {
            types::I64X2
        } else {
            types::I128
        };
        let function = self.compiler_rt_function(index, from, returned);
        let call = self.builder.ins().call(function, &[value]);
        let converted = self
            .builder
            .inst_results(call)
            .first()
            .copied()
            .ok_or_else(unsupported)?;
        let converted = if returned == types::I64X2 {
            self.builder.ins().bitcast(
                types::I128,
                MemFlagsData::new().with_endianness(Endianness::Little),
                converted,
            )
        } else {
            converted
        };
        self.saturate_i128_conversion(converted, value, signedness)
    }

    fn saturate_i128_conversion(
        &mut self,
        converted: Value,
        input: Value,
        signedness: Signedness,
    ) -> Lowered<Value> {
        let from = self.type_of(input);
        let (lower_bits, upper_bits) = conversion_bounds(signedness, from)?;
        let lower = self.float_constant(from, lower_bits)?;
        let too_low = self.builder.ins().fcmp(FloatCC::LessThan, input, lower);
        let (minimum, maximum) = conversion_extremes(signedness);
        let minimum = self.int_constant(minimum, types::I128)?;
        let converted = self.builder.ins().select(too_low, minimum, converted);
        let upper = self.float_constant(from, upper_bits)?;
        let too_high = self.builder.ins().fcmp(FloatCC::GreaterThan, input, upper);
        let maximum = self.int_constant(maximum, types::I128)?;
        let converted = self.builder.ins().select(too_high, maximum, converted);
        if signedness == Signedness::Unsigned {
            return Ok(converted);
        }
        let nan = self.builder.ins().fcmp(FloatCC::Unordered, input, input);
        let zero = self.int_constant(0, types::I128)?;
        Ok(self.builder.ins().select(nan, zero, converted))
    }

    fn float_constant(&mut self, ty: Type, bits: u64) -> Lowered<Value> {
        match ty {
            types::F32 => self.f32_constant(u128::from(bits)),
            types::F64 => self.f64_constant(u128::from(bits)),
            _ => Err(unsupported()),
        }
    }

    fn compiler_rt_argument(&mut self, value: Value) -> (Value, Type) {
        if !self.windows_x86_64_compiler_rt {
            return (value, types::I128);
        }
        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            16,
            4,
        ));
        let address = self.builder.ins().stack_addr(types::I64, slot, 0);
        self.builder
            .ins()
            .store(MemFlagsData::new(), value, address, 0);
        (address, types::I64)
    }

    fn compiler_rt_function(&mut self, index: u32, argument: Type, returned: Type) -> FuncRef {
        let mut signature = Signature::new(self.default_call_conv);
        signature.params.push(AbiParam::new(argument));
        signature.returns.push(AbiParam::new(returned));
        let signature = self.builder.func.import_signature(signature);
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(COMPILER_RT_NAMESPACE, index));
        self.builder.import_function(ExtFuncData {
            name: ExternalName::user(name),
            signature,
            colocated: false,
            patchable: false,
        })
    }
}
