//! Compiler-runtime conversion calls used by scalar lowering.

use cranelift_codegen::ir::{
    AbiParam, ExtFuncData, ExternalName, FuncRef, InstBuilder, MemFlagsData, Signature,
    StackSlotData, StackSlotKind, Type, UserExternalName, Value, types,
};

use super::value::Signedness;
use super::{Lowered, Lowerer, unsupported};

pub(super) const COMPILER_RT_NAMESPACE: u32 = 1;
const FLOATTI_SF: u32 = 0;
const FLOATTI_DF: u32 = 1;
const FLOATUNTI_SF: u32 = 2;
const FLOATUNTI_DF: u32 = 3;

pub(super) fn compiler_rt_symbol(index: u32) -> Option<&'static str> {
    match index {
        FLOATTI_SF => Some("__floattisf"),
        FLOATTI_DF => Some("__floattidf"),
        FLOATUNTI_SF => Some("__floatuntisf"),
        FLOATUNTI_DF => Some("__floatuntidf"),
        _ => None,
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

    fn compiler_rt_argument(&mut self, value: Value) -> (Value, Type) {
        if !self.indirect_i128_compiler_rt {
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

    fn compiler_rt_function(&mut self, index: u32, argument: Type, to: Type) -> FuncRef {
        let mut signature = Signature::new(self.default_call_conv);
        signature.params.push(AbiParam::new(argument));
        signature.returns.push(AbiParam::new(to));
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
