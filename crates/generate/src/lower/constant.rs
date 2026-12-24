//! Constant and pointer lowering over SSA values.

use cranelift_codegen::ir::immediates::{Ieee32, Ieee64, Imm64};
use cranelift_codegen::ir::{
    ExternalName, GlobalValueData, InstBuilder, Type, UserExternalName, Value, types,
};
use instance::constant::{ConstId, ConstScalar, ConstValue, RelocTarget};
use receipt::capability::capability_for_generate_construct;

use super::value::{mask_bits, to_i64};
use super::{Lowered, Lowerer, scalar_type, unsupported};

impl Lowerer<'_> {
    pub(super) fn constant_value(&mut self, id: ConstId) -> Lowered<Value> {
        let constant = self.body.constant(id).ok_or_else(unsupported)?;
        match constant.value {
            ConstValue::Scalar(ConstScalar::Int(bits)) => {
                let layout = self
                    .body
                    .layouts
                    .get(constant.layout)
                    .ok_or_else(unsupported)?;
                let ty = scalar_type(layout)?.ok_or_else(unsupported)?;
                self.scalar_const(ty, bits)
            }
            ConstValue::Scalar(ConstScalar::Pointer { target, addend }) => {
                Ok(self.pointer_value(target, addend))
            }
            _ => Err(capability_for_generate_construct("scalar-constant")),
        }
    }

    fn scalar_const(&mut self, ty: Type, bits: u128) -> Lowered<Value> {
        if ty == types::F32 {
            let raw = u32::try_from(bits).map_err(|_| unsupported())?;
            return Ok(self.builder.ins().f32const(Ieee32::with_bits(raw)));
        }
        if ty == types::F64 {
            let raw = u64::try_from(bits).map_err(|_| unsupported())?;
            return Ok(self.builder.ins().f64const(Ieee64::with_bits(raw)));
        }
        let imm = to_i64(mask_bits(bits, ty.bytes()))?;
        Ok(self.builder.ins().iconst(ty, imm))
    }

    fn pointer_value(&mut self, target: RelocTarget, addend: i64) -> Value {
        let (namespace, raw_index) = match target {
            RelocTarget::Alloc(id) => (1, id.0),
            RelocTarget::Symbol(id) => (0, id.0),
        };
        let name = ExternalName::user(
            self.builder
                .func
                .declare_imported_user_function(UserExternalName::new(namespace, raw_index)),
        );
        let gv = self
            .builder
            .func
            .create_global_value(GlobalValueData::Symbol {
                name,
                offset: Imm64::new(addend),
                colocated: true,
                tls: false,
            });
        self.builder.ins().symbol_value(types::I64, gv)
    }
}
