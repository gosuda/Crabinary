//! Block terminators: jumps, switches, returns, unwinding and direct or indirect calls.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    Block, ExtFuncData, ExternalName, FuncRef, InstBuilder, SigRef, Signature, TrapCode, Type,
    UserExternalName, Value, types,
};
use instance::abi::AbiId;
use instance::body::{SymbolId, SymbolKind};
use instance::mir::{BlockId, LocalId, Operand, Place};
use instance::terminator::{Callee, SwitchCase, TerminatorKind, UnwindAction};
use receipt::capability::capability_for_generate_construct;

use super::value::mask_bits;
use super::{Lowered, Lowerer, cast_abi, memory, place, temporary_memory_address, unsupported};
use crate::abi::{CallSignature, Passing};

/// The parts of one call terminator that do not name the callee.
pub(super) struct CallSite<'a> {
    pub(super) args: &'a [Operand],
    pub(super) destination: &'a Place,
    pub(super) target: Option<BlockId>,
}

fn has_landing_pad(unwind: UnwindAction) -> bool {
    matches!(
        unwind,
        UnwindAction::Cleanup(_) | UnwindAction::Terminate(_)
    )
}

impl Lowerer<'_> {
    /// Emits the terminator of the current block.
    pub(super) fn terminator(&mut self, kind: &TerminatorKind) -> Lowered<()> {
        match kind {
            TerminatorKind::Goto(target) => self.goto(*target),
            TerminatorKind::Switch {
                value,
                cases,
                otherwise,
            } => self.switch(value, cases, *otherwise),
            TerminatorKind::Return => self.return_local(),
            TerminatorKind::Unreachable => self.trap(),
            TerminatorKind::Resume => self.resume_unwind(),
            TerminatorKind::Abort(symbol) => self.abort(*symbol),
            TerminatorKind::Call {
                callee,
                args,
                destination,
                target,
                unwind,
            } => {
                let site = CallSite {
                    args,
                    destination,
                    target: *target,
                };
                self.call(callee, *unwind, &site)
            }
        }
    }

    pub(super) fn block_of(&self, id: BlockId) -> Lowered<Block> {
        let index = usize::try_from(id.0).map_err(|_| unsupported())?;
        self.blocks.get(index).copied().ok_or_else(unsupported)
    }

    pub(super) fn goto(&mut self, id: BlockId) -> Lowered<()> {
        let target = self.block_of(id)?;
        self.builder.ins().jump(target, &[]);
        Ok(())
    }

    fn switch(&mut self, value: &Operand, cases: &[SwitchCase], otherwise: BlockId) -> Lowered<()> {
        let tested = self.operand(value)?;
        let ty = self.builder.func.dfg.value_type(tested);
        if !ty.is_int() {
            return Err(unsupported());
        }
        for case in cases {
            let target = self.block_of(case.target)?;
            let expected = self.int_constant(mask_bits(case.value, ty.bytes()), ty)?;
            let hit = self.builder.ins().icmp(IntCC::Equal, tested, expected);
            let next = self.builder.create_block();
            self.builder.ins().brif(hit, target, &[], next, &[]);
            self.builder.switch_to_block(next);
        }
        self.goto(otherwise)
    }

    fn return_local(&mut self) -> Lowered<()> {
        let mut values: Vec<Value> = Vec::new();
        let ret_place = Place {
            local: LocalId(0),
            projection: Vec::new(),
        };
        match self.ret {
            Passing::One(ty) => {
                values.push(self.typed_operand(&Operand::Copy(ret_place.clone()), ty)?);
            }
            Passing::Pair(first_ty, second_ty) => {
                let pair = memory::read_pair_operand(
                    self,
                    &Operand::Copy(ret_place),
                    (first_ty, second_ty),
                )?;
                values.push(pair.0);
                values.push(pair.1);
            }
            Passing::Cast(plan) => {
                let addr = place::expect_memory_place(self, &ret_place)?;
                values.extend(cast_abi::load_piece_values(self, addr, plan)?);
            }
            Passing::Ignore | Passing::Indirect { .. } => {}
        }
        self.builder.ins().return_(&values);
        Ok(())
    }

    pub(super) fn trap(&mut self) -> Lowered<()> {
        let code = TrapCode::user(1).ok_or_else(unsupported)?;
        self.builder.ins().trap(code);
        Ok(())
    }

    pub(super) fn abort(&mut self, symbol: SymbolId) -> Lowered<()> {
        let signature = CallSignature {
            signature: Signature::new(self.default_call_conv),
            args: Vec::new(),
            ret: Passing::Ignore,
        };
        let (function, _) = self.import_symbol(symbol, &signature)?;
        self.builder.ins().call(function, &[]);
        self.trap()
    }

    fn call(&mut self, callee: &Callee, unwind: UnwindAction, site: &CallSite<'_>) -> Lowered<()> {
        match callee {
            Callee::Direct { symbol, abi } => self.direct_call(*symbol, *abi, unwind, site),
            Callee::Indirect { pointer, abi } => self.indirect_call(pointer, *abi, unwind, site),
            Callee::Intrinsic { name, .. } if name == "catch_unwind" => {
                self.emit_catch_unwind_intrinsic(site, unwind)
            }
            Callee::Intrinsic { name, .. } if name.starts_with("atomic_") => {
                Err(capability_for_generate_construct("atomic"))
            }
            Callee::Intrinsic { .. } => Err(unsupported()),
        }
    }

    fn check_call_unwind(&self, can_unwind: bool, unwind: UnwindAction) -> Lowered<()> {
        let needs_unwind = can_unwind || unwind != UnwindAction::Unreachable;
        if needs_unwind && !self.supports_unwind {
            return Err(capability_for_generate_construct("unwind"));
        }
        Ok(())
    }

    fn direct_call(
        &mut self,
        symbol: SymbolId,
        abi: AbiId,
        unwind: UnwindAction,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let (function, sig_ref, signature) = self.import(symbol, abi)?;
        self.check_call_unwind(false, unwind)?;
        let values = checked_call_values(self, &signature, site)?;
        if has_landing_pad(unwind) {
            return self.emit_try_call(function, sig_ref, &signature, &values, site, unwind);
        }
        let inst = self.builder.ins().call(function, &values);
        let results = self.builder.inst_results(inst).to_vec();
        self.finish_call_values(&results, &signature, site)
    }

    fn indirect_call(
        &mut self,
        pointer: &Operand,
        abi: AbiId,
        unwind: UnwindAction,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        self.check_call_unwind(record.can_unwind, unwind)?;
        let signature = crate::abi::lower(
            record,
            &self.body.layouts,
            self.default_call_conv,
            &self.target_triple,
        )?;
        let callee_val = self.typed_operand(pointer, types::I64)?;
        let values = checked_call_values(self, &signature, site)?;
        let sig_ref = self
            .builder
            .func
            .import_signature(signature.signature.clone());
        if has_landing_pad(unwind) {
            return self
                .emit_try_call_indirect(callee_val, sig_ref, &signature, &values, site, unwind);
        }
        let inst = self
            .builder
            .ins()
            .call_indirect(sig_ref, callee_val, &values);
        let results = self.builder.inst_results(inst).to_vec();
        self.finish_call_values(&results, &signature, site)
    }

    fn import(
        &mut self,
        symbol: SymbolId,
        abi: AbiId,
    ) -> Lowered<(FuncRef, SigRef, CallSignature)> {
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        self.check_call_unwind(record.can_unwind, UnwindAction::Unreachable)?;
        let signature = crate::abi::lower(
            record,
            &self.body.layouts,
            self.default_call_conv,
            &self.target_triple,
        )?;
        let (function, sig_ref) = self.import_symbol(symbol, &signature)?;
        Ok((function, sig_ref, signature))
    }

    fn import_symbol(
        &mut self,
        symbol: SymbolId,
        signature: &CallSignature,
    ) -> Lowered<(FuncRef, SigRef)> {
        let referenced = self.body.symbol_ref(symbol).ok_or_else(unsupported)?;
        match referenced.kind {
            SymbolKind::Function if !referenced.weak => {}
            SymbolKind::ThreadLocal => {
                return Err(capability_for_generate_construct("thread-local"));
            }
            SymbolKind::Function | SymbolKind::Data => return Err(unsupported()),
        }
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(0, symbol.0));
        let signature_ref = self
            .builder
            .func
            .import_signature(signature.signature.clone());
        let func = self.builder.import_function(ExtFuncData {
            name: ExternalName::user(name),
            signature: signature_ref,
            colocated: false,
            patchable: false,
        });
        Ok((func, signature_ref))
    }

    fn store_call_return(
        &mut self,
        results: &[Value],
        passing: Passing,
        destination: &Place,
    ) -> Lowered<()> {
        match passing {
            Passing::One(_) => {
                let result = results.first().copied().ok_or_else(unsupported)?;
                place::write_scalar_place(self, destination, result)
            }
            Passing::Pair(first_ty, second_ty) => {
                self.write_pair_values(results, destination, (first_ty, second_ty))
            }
            Passing::Cast(plan) => cast_abi::store_piece_place(self, destination, plan, results),
            Passing::Ignore | Passing::Indirect { .. } => Ok(()),
        }
    }

    fn write_pair_values(
        &mut self,
        results: &[Value],
        destination: &Place,
        types: (Type, Type),
    ) -> Lowered<()> {
        let first = results.first().copied().ok_or_else(unsupported)?;
        let second = results.get(1).copied().ok_or_else(unsupported)?;
        memory::write_pair_place(self, destination, (first, second), types)
    }

    pub(super) fn finish_call_values(
        &mut self,
        results: &[Value],
        signature: &CallSignature,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let Some(target) = site.target else {
            return self.trap();
        };
        self.store_call_return(results, signature.ret, site.destination)?;
        self.goto(target)
    }
}

fn checked_call_values(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    site: &CallSite<'_>,
) -> Lowered<Vec<Value>> {
    if site.args.len() != signature.args.len() {
        return Err(unsupported());
    }
    let hidden_return = usize::from(matches!(signature.ret, Passing::Indirect { .. }));
    let mut values = Vec::with_capacity(site.args.len() + hidden_return);
    if hidden_return == 1 {
        let destination = place::expect_memory_place(lowerer, site.destination)?;
        values.push(destination);
    }
    for (operand, passing) in site.args.iter().zip(&signature.args) {
        push_call_value(lowerer, &mut values, *passing, operand)?;
    }
    Ok(values)
}

fn push_call_value(
    lowerer: &mut Lowerer<'_>,
    values: &mut Vec<Value>,
    passing: Passing,
    operand: &Operand,
) -> Lowered<()> {
    match passing {
        Passing::Ignore => {}
        Passing::One(ty) => values.push(lowerer.typed_operand(operand, ty)?),
        Passing::Pair(first_ty, second_ty) => {
            let pair = memory::read_pair_operand(lowerer, operand, (first_ty, second_ty))?;
            values.push(pair.0);
            values.push(pair.1);
        }
        Passing::Cast(..) | Passing::Indirect { .. } => {
            push_memory_call_value(lowerer, values, passing, operand)?;
        }
    }
    Ok(())
}

fn push_memory_call_value(
    lowerer: &mut Lowerer<'_>,
    values: &mut Vec<Value>,
    passing: Passing,
    operand: &Operand,
) -> Lowered<()> {
    match passing {
        Passing::Cast(plan) => {
            for _ in 0..plan.register_padding() {
                values.push(lowerer.builder.ins().iconst(types::I64, 0));
            }
            values.extend(cast_abi::operand_piece_values(lowerer, plan, operand)?);
        }
        Passing::Indirect { layout } => {
            let address = indirect_temporary_address(lowerer, layout)?;
            memory::copy_operand_to_addr(lowerer, address, operand, layout)?;
            values.push(address);
        }
        _ => return Err(unsupported()),
    }
    Ok(())
}

fn indirect_temporary_address(
    lowerer: &mut Lowerer<'_>,
    layout: instance::layout::LayoutId,
) -> Lowered<Value> {
    let indirect_layout = lowerer.layout_of(layout)?;
    temporary_memory_address(lowerer, indirect_layout.size, indirect_layout.align)
}
