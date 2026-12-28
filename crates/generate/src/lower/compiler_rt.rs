//! Compiler-runtime calls used by scalar and unwind lowering.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Endianness, ExtFuncData, ExternalName, FuncRef, InstBuilder, MemFlagsData, Signature,
    StackSlotData, StackSlotKind, TrapCode, Type, UserExternalName, Value, types,
};

use instance::mir::BinaryOp;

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
const DIVTI3: u32 = 8;
const MODTI3: u32 = 9;
const UDIVTI3: u32 = 10;
const UMODTI3: u32 = 11;
const FMODF: u32 = 12;
const FMOD: u32 = 13;
const UNWIND_RESUME: u32 = 14;
const COMPILER_RT_SYMBOLS: &[&str] = &[
    "__floattisf",
    "__floattidf",
    "__floatuntisf",
    "__floatuntidf",
    "__fixsfti",
    "__fixdfti",
    "__fixunssfti",
    "__fixunsdfti",
    "__divti3",
    "__modti3",
    "__udivti3",
    "__umodti3",
    "fmodf",
    "fmod",
    "_Unwind_Resume",
    "fminf",
    "fmin",
    "fmaxf",
    "fmax",
    "sinf",
    "sin",
    "cosf",
    "cos",
    "expf",
    "exp",
    "exp2f",
    "exp2",
    "logf",
    "log",
    "log10f",
    "log10",
    "log2f",
    "log2",
    "roundf",
    "round",
    "powf",
    "pow",
    "memmove",
    "memset",
    "memcmp",
];

pub(super) fn compiler_rt_symbol(index: u32) -> Option<&'static str> {
    COMPILER_RT_SYMBOLS
        .get(usize::try_from(index).ok()?)
        .copied()
}

pub(super) fn runtime_index(name: &str) -> Option<u32> {
    COMPILER_RT_SYMBOLS
        .iter()
        .position(|symbol| *symbol == name)
        .and_then(|index| u32::try_from(index).ok())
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

fn division_index(op: BinaryOp, signedness: Signedness) -> Lowered<u32> {
    match (op, signedness) {
        (BinaryOp::Div, Signedness::Signed) => Ok(DIVTI3),
        (BinaryOp::Rem, Signedness::Signed) => Ok(MODTI3),
        (BinaryOp::Div, Signedness::Unsigned) => Ok(UDIVTI3),
        (BinaryOp::Rem, Signedness::Unsigned) => Ok(UMODTI3),
        _ => Err(unsupported()),
    }
}

impl Lowerer<'_> {
    /// Calls `_Unwind_Resume` with the active exception pointer at the end of a cleanup pad.
    pub(super) fn call_unwind_resume(&mut self, exc_ptr: Value) {
        let mut signature = Signature::new(self.default_call_conv);
        signature.params.push(AbiParam::new(types::I64));
        let signature = self.builder.func.import_signature(signature);
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(
                COMPILER_RT_NAMESPACE,
                UNWIND_RESUME,
            ));
        let function = self.builder.import_function(ExtFuncData {
            name: ExternalName::user(name),
            signature,
            colocated: false,
            patchable: false,
        });
        self.builder.ins().call(function, &[exc_ptr]);
    }

    /// Floating remainder uses the same `fmod` operation as the pinned compiler.
    pub(super) fn float_remainder(&mut self, lhs: Value, rhs: Value) -> Lowered<Value> {
        let ty = self.type_of(lhs);
        if ty != self.type_of(rhs) {
            return Err(unsupported());
        }
        let index = match ty {
            types::F32 => FMODF,
            types::F64 => FMOD,
            _ => return Err(unsupported()),
        };
        let function = self.compiler_rt_function(index, &[ty, ty], ty);
        let call = self.builder.ins().call(function, &[lhs, rhs]);
        self.builder
            .inst_results(call)
            .first()
            .copied()
            .ok_or_else(unsupported)
    }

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
        let function = self.compiler_rt_function(index, &[argument_type], to);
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
        let function = self.compiler_rt_function(index, &[from], returned);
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

    pub(super) fn i128_divide(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<Value> {
        if self.type_of(lhs) != types::I128 || self.type_of(rhs) != types::I128 {
            return Err(unsupported());
        }
        self.guard_i128_division(lhs, rhs, signedness)?;
        let index = division_index(op, signedness)?;
        let (dividend, dividend_type) = self.compiler_rt_argument(lhs);
        let (divisor, divisor_type) = self.compiler_rt_argument(rhs);
        let returned = if self.windows_x86_64_compiler_rt {
            types::I64X2
        } else {
            types::I128
        };
        let function = self.compiler_rt_function(index, &[dividend_type, divisor_type], returned);
        let call = self.builder.ins().call(function, &[dividend, divisor]);
        let result = self
            .builder
            .inst_results(call)
            .first()
            .copied()
            .ok_or_else(unsupported)?;
        if returned != types::I64X2 {
            return Ok(result);
        }
        Ok(self.builder.ins().bitcast(
            types::I128,
            MemFlagsData::new().with_endianness(Endianness::Little),
            result,
        ))
    }

    fn guard_i128_division(
        &mut self,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<()> {
        let zero = self.int_constant(0, types::I128)?;
        let divisor_zero = self.builder.ins().icmp(IntCC::Equal, rhs, zero);
        self.builder
            .ins()
            .trapnz(divisor_zero, TrapCode::INTEGER_DIVISION_BY_ZERO);
        if signedness != Signedness::Signed {
            return Ok(());
        }
        self.guard_signed_int_overflow(lhs, rhs)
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

    pub(super) fn compiler_rt_function(
        &mut self,
        index: u32,
        arguments: &[Type],
        returned: Type,
    ) -> FuncRef {
        let mut signature = Signature::new(self.default_call_conv);
        for argument in arguments {
            signature.params.push(AbiParam::new(*argument));
        }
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
