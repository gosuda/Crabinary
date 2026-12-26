//! Direct, indirect and runtime calls with the pass modes of their records.

use cranelift_codegen::ir::{
    AbiParam, ExtFuncData, ExternalName, FuncRef, InstBuilder, SigRef, Signature, Type,
    UserExternalName, Value, types,
};
use cranelift_codegen::isa::CallConv;
use instance::abi::AbiId;
use instance::body::{SymbolId, SymbolKind};
use instance::layout::LayoutId;
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{Callee, UnwindAction};
use receipt::capability::capability_for_generate_construct;

use super::memory::Val;
use super::{Lowered, Lowerer, construct, ensure, unsupported};
use crate::abi::{CallSignature, Passing};
use crate::variadic::{Thunk, ThunkCallee};

/// The parts of one call terminator that do not name the callee.
#[derive(Clone, Copy)]
pub(super) struct CallTerm<'t> {
    pub(super) args: &'t [Operand],
    pub(super) destination: &'t Place,
    pub(super) target: Option<BlockId>,
    pub(super) unwind: UnwindAction,
}

/// What a call instruction calls.
#[derive(Clone, Copy)]
pub(super) enum Target {
    Direct(FuncRef),
    Indirect(SigRef, Value),
}

impl Lowerer<'_> {
    pub(super) fn call(&mut self, callee: &Callee, term: &CallTerm<'_>) -> Lowered<()> {
        match callee {
            Callee::Direct { symbol, abi } => {
                let signature = self.call_signature(*abi)?;
                let target = self.direct_target(*symbol, &signature)?;
                self.call_record(target, None, &signature, term)
            }
            Callee::Indirect { pointer, abi } => {
                let signature = self.call_signature(*abi)?;
                let pointer = self.value(pointer)?;
                self.indirect_call(pointer, &signature, term)
            }
            Callee::Intrinsic {
                name, type_args, ..
            } => self.intrinsic(name, type_args, term),
        }
    }

    fn call_signature(&self, abi: AbiId) -> Lowered<CallSignature> {
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        crate::abi::lower(record, &self.body.layouts)
    }

    fn direct_target(&mut self, symbol: SymbolId, signature: &CallSignature) -> Lowered<Target> {
        let params = signature.signature.clone();
        if signature.vector_registers == 0 {
            return self.import_symbol(symbol, params).map(Target::Direct);
        }
        self.function_symbol(symbol)?;
        let thunk = Thunk {
            vector_registers: signature.vector_registers,
            callee: ThunkCallee::Symbol(symbol.0),
        };
        self.import_thunk(thunk, params).map(Target::Direct)
    }

    /// A variadic call that needs `AL` calls a thunk and passes it the
    /// function pointer as one more argument, which the callee never reads.
    fn indirect_call(
        &mut self,
        pointer: Value,
        signature: &CallSignature,
        term: &CallTerm<'_>,
    ) -> Lowered<()> {
        let mut params = signature.signature.clone();
        if signature.vector_registers == 0 {
            let sigref = self.builder.import_signature(params);
            return self.call_record(Target::Indirect(sigref, pointer), None, signature, term);
        }
        let thunk = Thunk {
            vector_registers: signature.vector_registers,
            callee: crate::variadic::appended_pointer(&params.params),
        };
        params.params.push(AbiParam::new(types::I64));
        let target = Target::Direct(self.import_thunk(thunk, params)?);
        self.call_record(target, Some(pointer), signature, term)
    }

    fn import_thunk(&mut self, thunk: Thunk, signature: Signature) -> Lowered<FuncRef> {
        let position = self.thunks.iter().position(|known| *known == thunk);
        let index = position.unwrap_or_else(|| {
            self.thunks.push(thunk);
            self.thunks.len() - 1
        });
        let index = u32::try_from(index).map_err(|_| construct("c-variadic-call"))?;
        Ok(self.import(4, index, signature))
    }

    /// Declares a body symbol.
    pub(super) fn import_symbol(
        &mut self,
        symbol: SymbolId,
        signature: Signature,
    ) -> Lowered<FuncRef> {
        self.function_symbol(symbol)?;
        Ok(self.import(0, symbol.0, signature))
    }

    /// A thread-local or LLVM intrinsic callee has no lowering.
    fn function_symbol(&self, symbol: SymbolId) -> Lowered<()> {
        let referenced = self.body.symbol_ref(symbol).ok_or_else(unsupported)?;
        ensure(!referenced.name.starts_with("llvm."))?;
        match referenced.kind {
            SymbolKind::Function => Ok(()),
            SymbolKind::ThreadLocal => Err(capability_for_generate_construct("thread-local")),
            SymbolKind::Data => Err(construct("call")),
        }
    }

    fn import(&mut self, namespace: u32, index: u32, signature: Signature) -> FuncRef {
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(namespace, index));
        let signature = self.builder.import_signature(signature);
        self.builder.import_function(ExtFuncData {
            name: ExternalName::user(name),
            signature,
            colocated: false,
            patchable: false,
        })
    }

    /// Calls a C runtime function that never unwinds into this frame's
    /// landing pads.
    pub(super) fn call_runtime(
        &mut self,
        name: &'static str,
        params: &[AbiParam],
        returns: &[AbiParam],
        args: &[Value],
    ) -> Lowered<Vec<Value>> {
        let position = self.runtime.iter().position(|known| *known == name);
        let index = position.unwrap_or_else(|| {
            self.runtime.push(name);
            self.runtime.len() - 1
        });
        let mut signature = Signature::new(CallConv::SystemV);
        signature.params.extend_from_slice(params);
        signature.returns.extend_from_slice(returns);
        let index = u32::try_from(index).map_err(|_| construct("call"))?;
        let function = self.import(2, index, signature);
        let call = self.builder.ins().call(function, args);
        Ok(self.builder.inst_results(call).to_vec())
    }

    fn call_record(
        &mut self,
        target: Target,
        appended: Option<Value>,
        signature: &CallSignature,
        term: &CallTerm<'_>,
    ) -> Lowered<()> {
        let slot = self.return_slot(&signature.ret, term.destination)?;
        let mut values = self.arguments(signature, term, slot)?;
        values.extend(appended);
        let results = if signature.can_unwind && term.unwind != UnwindAction::Unreachable {
            self.invoke(target, &values, term.unwind)?
        } else {
            self.plain_call(target, &values)
        };
        let Some(next) = term.target else {
            return self.trap();
        };
        self.receive(&signature.ret, (&results, slot), term.destination)?;
        self.goto(next)
    }

    fn arguments(
        &mut self,
        signature: &CallSignature,
        term: &CallTerm<'_>,
        slot: Option<Value>,
    ) -> Lowered<Vec<Value>> {
        let mut values = Vec::new();
        values.extend(slot);
        ensure(term.args.len() == signature.args.len())?;
        for (operand, passing) in term.args.iter().zip(&signature.args) {
            self.argument(operand, passing, &mut values)?;
        }
        self.check_params(&signature.signature, &values)?;
        Ok(values)
    }

    fn check_params(&self, signature: &Signature, values: &[Value]) -> Lowered<()> {
        ensure(signature.params.len() == values.len())?;
        let matching = signature
            .params
            .iter()
            .zip(values)
            .all(|(param, value)| param.value_type == self.type_of(*value));
        ensure(matching)
    }

    fn plain_call(&mut self, target: Target, args: &[Value]) -> Vec<Value> {
        let call = match target {
            Target::Direct(function) => self.builder.ins().call(function, args),
            Target::Indirect(signature, pointer) => {
                self.builder.ins().call_indirect(signature, pointer, args)
            }
        };
        self.builder.inst_results(call).to_vec()
    }

    fn return_slot(&mut self, ret: &Passing, destination: &Place) -> Lowered<Option<Value>> {
        if *ret != Passing::Indirect {
            return Ok(None);
        }
        let id = self
            .code
            .place_layout(destination)
            .ok_or_else(unsupported)?;
        let layout = self.layout(id)?;
        self.slot(layout.size, layout.align).map(Some)
    }

    fn argument(
        &mut self,
        operand: &Operand,
        passing: &Passing,
        values: &mut Vec<Value>,
    ) -> Lowered<()> {
        let (value, id) = self.operand(operand)?;
        values.extend(self.passed_values(passing, value, id)?);
        Ok(())
    }

    /// The callee owns indirect arguments, so it gets a copy.
    fn passed_values(
        &mut self,
        passing: &Passing,
        value: Val,
        id: instance::layout::LayoutId,
    ) -> Lowered<Vec<Value>> {
        match passing {
            Passing::Ignore => Ok(Vec::new()),
            Passing::Direct => value.scalar(construct("call")).map(|value| vec![value]),
            Passing::Promoted { to, signed } => {
                let value = value.scalar(construct("c-variadic-call"))?;
                Ok(vec![self.promote(value, *to, *signed)])
            }
            Passing::Pair => value
                .pair(construct("call"))
                .map(|(first, second)| vec![first, second]),
            Passing::Cast(plan) => self.gather(plan, value, id),
            Passing::Indirect => self.spill(value, id).map(|address| vec![address]),
        }
    }

    fn promote(&mut self, value: Value, to: Type, signed: bool) -> Value {
        if self.type_of(value) == to {
            value
        } else if to.is_float() {
            self.builder.ins().fpromote(to, value)
        } else if signed {
            self.builder.ins().sextend(to, value)
        } else {
            self.builder.ins().uextend(to, value)
        }
    }

    fn receive(
        &mut self,
        ret: &Passing,
        (results, slot): (&[Value], Option<Value>),
        destination: &Place,
    ) -> Lowered<()> {
        let id = self
            .code
            .place_layout(destination)
            .ok_or_else(unsupported)?;
        if *ret == Passing::Ignore || self.layout(id)?.size == 0 {
            return Ok(());
        }
        let value = self.result_value(ret, (results, slot), id)?;
        self.write(destination, value)
    }

    fn result_value(
        &mut self,
        ret: &Passing,
        (results, slot): (&[Value], Option<Value>),
        id: LayoutId,
    ) -> Lowered<Val> {
        match ret {
            Passing::Ignore => Ok(Val::None),
            Passing::Promoted { .. } => Err(construct("call")),
            Passing::Direct => results
                .first()
                .copied()
                .map(Val::Scalar)
                .ok_or_else(unsupported),
            Passing::Pair => match results {
                [first, second] => Ok(Val::Pair(*first, *second)),
                _ => Err(construct("call")),
            },
            Passing::Cast(plan) => self.spread(plan, results, id),
            Passing::Indirect => self.load(slot.ok_or_else(unsupported)?, id),
        }
    }
}
