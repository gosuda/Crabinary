//! Block terminators: jumps, switches, returns and non-unwinding direct or indirect calls.

use cranelift_codegen::ir::Inst;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    Block, ExtFuncData, ExternalName, FuncRef, InstBuilder, TrapCode, UserExternalName, Value,
    types,
};
use instance::abi::AbiId;
use instance::body::{SymbolId, SymbolKind};
use instance::mir::{BlockId, LocalId, Operand, Place};
use instance::terminator::{Callee, SwitchCase, TerminatorKind, UnwindAction};
use receipt::capability::capability_for_generate_construct;

use super::value::{mask_bits, to_i64};
use super::{Lowered, Lowerer, place, unsupported};
use crate::abi::CallSignature;

/// The parts of one call terminator that do not name the callee.
struct CallSite<'a> {
    args: &'a [Operand],
    destination: &'a Place,
    target: Option<BlockId>,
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
            TerminatorKind::Resume => Err(capability_for_generate_construct("unwind")),
            TerminatorKind::Abort(_) => Err(unsupported()),
        }
    }

    fn block(&self, id: BlockId) -> Lowered<Block> {
        let index = usize::try_from(id.0).map_err(|_| unsupported())?;
        self.blocks.get(index).copied().ok_or_else(unsupported)
    }

    fn goto(&mut self, target: BlockId) -> Lowered<()> {
        let block = self.block(target)?;
        self.builder.ins().jump(block, &[]);
        Ok(())
    }

    fn switch(
        &mut self,
        discr: &Operand,
        cases: &[SwitchCase],
        otherwise: BlockId,
    ) -> Lowered<()> {
        let value = self.operand(discr)?;
        let ty = self.builder.func.dfg.value_type(value);
        if !ty.is_int() {
            return Err(unsupported());
        }
        for case in cases {
            let target = self.block(case.target)?;
            if mask_bits(case.value, ty.bytes()) != case.value {
                continue;
            }
            let next = self.builder.create_block();
            let imm = to_i64(case.value)?;
            let hit = self.builder.ins().icmp_imm(IntCC::Equal, value, imm);
            self.builder.ins().brif(hit, target, &[], next, &[]);
            self.builder.switch_to_block(next);
        }
        self.goto(otherwise)
    }

    fn return_local(&mut self) -> Lowered<()> {
        let mut values: Vec<Value> = Vec::new();
        if let Some(ty) = self.ret {
            let ret_place = Place {
                local: LocalId(0),
                projection: Vec::new(),
            };
            values.push(self.typed_operand(&Operand::Copy(ret_place), ty)?);
        }
        self.builder.ins().return_(&values);
        Ok(())
    }

    fn trap(&mut self) -> Lowered<()> {
        let code = TrapCode::user(1).ok_or_else(unsupported)?;
        self.builder.ins().trap(code);
        Ok(())
    }

    fn call(&mut self, callee: &Callee, unwind: UnwindAction, site: &CallSite<'_>) -> Lowered<()> {
        match callee {
            Callee::Direct { symbol, abi } => self.direct_call(*symbol, *abi, unwind, site),
            Callee::Indirect { pointer, abi } => self.indirect_call(pointer, *abi, unwind, site),
            Callee::Intrinsic { name, .. } if name.starts_with("atomic_") => {
                Err(capability_for_generate_construct("atomic"))
            }
            Callee::Intrinsic { .. } => Err(unsupported()),
        }
    }

    fn direct_call(
        &mut self,
        symbol: SymbolId,
        abi: AbiId,
        unwind: UnwindAction,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let (function, signature) = self.import(symbol, abi)?;
        if unwind != UnwindAction::Unreachable {
            return Err(capability_for_generate_construct("unwind"));
        }
        if site.args.len() != signature.args.len() {
            return Err(unsupported());
        }
        let values = call_values(self, &signature, site)?;
        let inst = self.builder.ins().call(function, &values);
        self.finish_call(inst, &signature, site)
    }

    fn indirect_call(
        &mut self,
        pointer: &Operand,
        abi: AbiId,
        unwind: UnwindAction,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        if record.can_unwind || unwind != UnwindAction::Unreachable {
            return Err(capability_for_generate_construct("unwind"));
        }
        let signature = crate::abi::lower(record, &self.body.layouts, self.default_call_conv)?;
        if site.args.len() != signature.args.len() {
            return Err(unsupported());
        }
        let callee_val = self.typed_operand(pointer, types::I64)?;
        let values = call_values(self, &signature, site)?;
        let sig_ref = self
            .builder
            .func
            .import_signature(signature.signature.clone());
        let inst = self
            .builder
            .ins()
            .call_indirect(sig_ref, callee_val, &values);
        self.finish_call(inst, &signature, site)
    }

    fn import(&mut self, symbol: SymbolId, abi: AbiId) -> Lowered<(FuncRef, CallSignature)> {
        let target = self.body.symbol(symbol).ok_or_else(unsupported)?;
        if target.kind != SymbolKind::Function {
            return Err(unsupported());
        }
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        if record.can_unwind {
            return Err(capability_for_generate_construct("unwind"));
        }
        let signature = crate::abi::lower(record, &self.body.layouts, self.default_call_conv)?;
        let name = UserExternalName::new(0, symbol.0);
        let name_ref = self.builder.func.declare_imported_user_function(name);
        let sig_ref = self
            .builder
            .func
            .import_signature(signature.signature.clone());
        let function = self.builder.func.import_function(ExtFuncData {
            name: ExternalName::User(name_ref),
            signature: sig_ref,
            colocated: false,
            patchable: false,
        });
        Ok((function, signature))
    }

    fn finish_call(
        &mut self,
        inst: Inst,
        signature: &CallSignature,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let Some(target) = site.target else {
            return self.trap();
        };
        if signature.ret.is_some() {
            let result = self.builder.inst_results(inst).first().copied();
            let result = result.ok_or_else(unsupported)?;
            place::write_scalar_place(self, site.destination, result)?;
        }
        self.goto(target)
    }
}

fn call_values(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    site: &CallSite<'_>,
) -> Lowered<Vec<Value>> {
    let mut values = Vec::new();
    for (operand, expected) in site.args.iter().zip(&signature.args) {
        if let Some(ty) = *expected {
            values.push(lowerer.typed_operand(operand, ty)?);
        }
    }
    Ok(values)
}
