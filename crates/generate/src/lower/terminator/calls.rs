//! Direct and indirect calls share one ABI, argument and unwind path. A System V
//! variadic thunk changes only the physical target and the optional trailing pointer.

use cranelift_codegen::ir::{
    AbiParam, ExtFuncData, ExternalName, FuncRef, InstBuilder, SigRef, Signature, UserExternalName,
    Value, types,
};
use instance::abi::AbiId;
use instance::body::{SymbolId, SymbolKind};
use instance::terminator::{Callee, UnwindAction};
use receipt::capability::capability_for_generate_construct;

use super::super::{Lowered, Lowerer, intrinsic, unsupported};
use super::CallSite;
use super::call_args::checked_call_values;
use crate::abi::CallSignature;
use crate::variadic::{THUNK_NAMESPACE, Thunk, ThunkCallee, appended_pointer};

enum Target {
    Named(UserExternalName),
    Pointer(Value),
}

struct PreparedCall {
    target: Target,
    signature: CallSignature,
    values: Vec<Value>,
}

impl Lowerer<'_> {
    pub(in crate::lower) fn abort(&mut self, symbol: SymbolId) -> Lowered<()> {
        let name = self.function_name(symbol)?;
        let signature = self
            .builder
            .import_signature(Signature::new(self.default_call_conv));
        let function = self.import_named(name, signature);
        self.builder.ins().call(function, &[]);
        self.trap()
    }

    pub(super) fn call(
        &mut self,
        callee: &Callee,
        unwind: UnwindAction,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let (abi, target) = match callee {
            Callee::Direct { symbol, abi } => (*abi, Target::Named(self.function_name(*symbol)?)),
            Callee::Indirect { pointer, abi } => (
                *abi,
                Target::Pointer(self.typed_operand(pointer, types::I64)?),
            ),
            Callee::Intrinsic { name, .. } if name == "catch_unwind" => {
                return self.emit_catch_unwind_intrinsic(site, unwind);
            }
            Callee::Intrinsic { .. } => return intrinsic::call(self, callee, unwind, site),
        };
        let signature = self.call_signature(abi, unwind)?;
        let values = checked_call_values(self, &signature, site)?;
        let mut call = PreparedCall {
            target,
            signature,
            values,
        };
        self.prepare_target(&mut call)?;
        self.emit_call(call, site, unwind)
    }

    fn call_signature(&self, abi: AbiId, unwind: UnwindAction) -> Lowered<CallSignature> {
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        if !self.supports_unwind && (record.can_unwind || unwind != UnwindAction::Unreachable) {
            return Err(capability_for_generate_construct("unwind"));
        }
        crate::abi::lower(
            record,
            &self.body.layouts,
            self.default_call_conv,
            &self.target_triple,
        )
    }

    fn function_name(&self, symbol: SymbolId) -> Lowered<UserExternalName> {
        let referenced = self.body.symbol_ref(symbol).ok_or_else(unsupported)?;
        if referenced.kind == SymbolKind::ThreadLocal {
            return Err(capability_for_generate_construct("thread-local"));
        }
        if referenced.kind != SymbolKind::Function
            || referenced.weak
            || referenced.name.starts_with("llvm.")
        {
            return Err(unsupported());
        }
        Ok(UserExternalName::new(0, symbol.0))
    }

    fn prepare_target(&mut self, call: &mut PreparedCall) -> Lowered<()> {
        let Some(vector_registers) = call.signature.vector_registers else {
            return Ok(());
        };
        let callee = match &call.target {
            Target::Named(name) => ThunkCallee::Symbol(name.index),
            Target::Pointer(pointer) => {
                append_callee(&mut call.signature, &mut call.values, *pointer)
            }
        };
        let thunk = Thunk {
            vector_registers,
            callee,
        };
        let position = self.thunks.iter().position(|known| *known == thunk);
        let index = position.unwrap_or_else(|| {
            self.thunks.push(thunk);
            self.thunks.len() - 1
        });
        let index = u32::try_from(index)
            .map_err(|_| capability_for_generate_construct("c-variadic-call"))?;
        call.target = Target::Named(UserExternalName::new(THUNK_NAMESPACE, index));
        Ok(())
    }

    fn import_named(&mut self, name: UserExternalName, signature: SigRef) -> FuncRef {
        let name = self.builder.func.declare_imported_user_function(name);
        self.builder.import_function(ExtFuncData {
            name: ExternalName::user(name),
            signature,
            colocated: false,
            patchable: false,
        })
    }

    fn emit_call(
        &mut self,
        call: PreparedCall,
        site: &CallSite<'_>,
        unwind: UnwindAction,
    ) -> Lowered<()> {
        let PreparedCall {
            target,
            signature,
            values,
        } = call;
        let sig_ref = self.builder.import_signature(signature.signature.clone());
        let landing_pad = matches!(
            unwind,
            UnwindAction::Cleanup(_) | UnwindAction::Terminate(_)
        );
        let inst = match (target, landing_pad) {
            (Target::Named(name), true) => {
                let function = self.import_named(name, sig_ref);
                return self.emit_try_call(function, sig_ref, &signature, &values, site, unwind);
            }
            (Target::Named(name), false) => {
                let function = self.import_named(name, sig_ref);
                self.builder.ins().call(function, &values)
            }
            (Target::Pointer(pointer), true) => {
                return self
                    .emit_try_call_indirect(pointer, sig_ref, &signature, &values, site, unwind);
            }
            (Target::Pointer(pointer), false) => {
                self.builder.ins().call_indirect(sig_ref, pointer, &values)
            }
        };
        let results = self.builder.inst_results(inst).to_vec();
        self.finish_call_values(&results, &signature, site)
    }
}

fn append_callee(
    signature: &mut CallSignature,
    values: &mut Vec<Value>,
    pointer: Value,
) -> ThunkCallee {
    let params = &mut signature.signature.params;
    let callee = appended_pointer(params);
    params.push(AbiParam::new(types::I64));
    values.push(pointer);
    callee
}
