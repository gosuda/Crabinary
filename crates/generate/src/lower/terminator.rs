//! Block terminators: jumps, switches, returns and non-unwinding direct calls.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    Block, ExtFuncData, ExternalName, FuncRef, InstBuilder, TrapCode, UserExternalName, Value,
};
use instance::abi::AbiId;
use instance::body::{SymbolId, SymbolKind};
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{Callee, SwitchCase, TerminatorKind, UnwindAction};
use receipt::capability::capability_for_generate_construct;

use super::value::{mask_bits, to_i64};
use super::{Lowered, Lowerer, unsupported};
use crate::abi::CallSignature;

/// The parts of one call terminator that do not name the callee.
struct CallSite<'a> {
    args: &'a [Operand],
    destination: &'a Place,
    target: Option<BlockId>,
}

impl Lowerer<'_> {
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
            TerminatorKind::Resume => Err(capability_for_generate_construct("unwind")),
            TerminatorKind::Abort(_) => Err(capability_for_generate_construct("call")),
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

    fn block_of(&self, id: BlockId) -> Lowered<Block> {
        let index = usize::try_from(id.0).map_err(|_| unsupported())?;
        self.blocks.get(index).copied().ok_or_else(unsupported)
    }

    fn goto(&mut self, id: BlockId) -> Lowered<()> {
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
            let imm = to_i64(mask_bits(case.value, ty.bytes()))?;
            let expected = self.builder.ins().iconst(ty, imm);
            let hit = self.builder.ins().icmp(IntCC::Equal, tested, expected);
            let next = self.builder.create_block();
            self.builder.ins().brif(hit, target, &[], next, &[]);
            self.builder.switch_to_block(next);
        }
        self.goto(otherwise)
    }

    fn return_local(&mut self) -> Lowered<()> {
        let mut values: Vec<Value> = Vec::new();
        if let Some(ty) = self.ret {
            let place = Place {
                local: instance::mir::LocalId(0),
                projection: Vec::new(),
            };
            values.push(self.typed_operand(&Operand::Copy(place), ty)?);
        }
        self.builder.ins().return_(&values);
        Ok(())
    }

    fn typed_operand(
        &mut self,
        operand: &Operand,
        ty: cranelift_codegen::ir::Type,
    ) -> Lowered<Value> {
        let value = self.operand(operand)?;
        if self.builder.func.dfg.value_type(value) != ty {
            return Err(unsupported());
        }
        Ok(value)
    }

    fn trap(&mut self) -> Lowered<()> {
        let code = TrapCode::user(1).ok_or_else(unsupported)?;
        self.builder.ins().trap(code);
        Ok(())
    }

    fn call(&mut self, callee: &Callee, unwind: UnwindAction, site: &CallSite<'_>) -> Lowered<()> {
        let (symbol, abi) = match callee {
            Callee::Direct { symbol, abi } => (*symbol, *abi),
            Callee::Intrinsic { name, .. } if name.starts_with("atomic_") => {
                return Err(capability_for_generate_construct("atomic"));
            }
            Callee::Indirect { .. } => return Err(capability_for_generate_construct("call")),
            Callee::Intrinsic { .. } => return Err(unsupported()),
        };
        let (function, signature) = self.import(symbol, abi)?;
        if unwind != UnwindAction::Unreachable {
            return Err(capability_for_generate_construct("unwind"));
        }
        self.emit_call(function, &signature, site)
    }

    fn import(&mut self, symbol: SymbolId, abi: AbiId) -> Lowered<(FuncRef, CallSignature)> {
        let referenced = self.body.symbol_ref(symbol).ok_or_else(unsupported)?;
        match referenced.kind {
            SymbolKind::Function if !referenced.weak => {}
            SymbolKind::ThreadLocal => {
                return Err(capability_for_generate_construct("thread-local"));
            }
            SymbolKind::Function | SymbolKind::Data => {
                return Err(capability_for_generate_construct("global-access"));
            }
        }
        let record = self.abis.get(abi).ok_or_else(unsupported)?;
        if record.can_unwind {
            return Err(capability_for_generate_construct("unwind"));
        }
        let signature = crate::abi::lower(record, &self.body.layouts)?;
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(0, symbol.0));
        let signature_ref = self
            .builder
            .func
            .import_signature(signature.signature.clone());
        let function = self.builder.import_function(ExtFuncData {
            name: ExternalName::user(name),
            signature: signature_ref,
            colocated: false,
            patchable: false,
        });
        Ok((function, signature))
    }

    fn emit_call(
        &mut self,
        function: FuncRef,
        signature: &CallSignature,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        if site.args.len() != signature.args.len() {
            return Err(unsupported());
        }
        let values = call_values(self, signature, site)?;
        let call = self.builder.ins().call(function, &values);
        let Some(target) = site.target else {
            return self.trap();
        };
        if signature.ret.is_some() {
            let result = self.builder.inst_results(call).first().copied();
            let result = result.ok_or_else(unsupported)?;
            let var = self.scalar_var(site.destination)?;
            self.builder
                .try_def_var(var, result)
                .map_err(|_| unsupported())?;
        }
        self.goto(target)
    }
}

fn call_values(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    site: &CallSite<'_>,
) -> Lowered<Vec<Value>> {
    let mut values = Vec::with_capacity(site.args.len());
    for (operand, ty) in site.args.iter().zip(&signature.args) {
        if let Some(ty) = *ty {
            values.push(lowerer.typed_operand(operand, ty)?);
        }
    }
    Ok(values)
}
