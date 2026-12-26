//! Block terminators: jumps, switches, returns, aborts and resumes.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, InstBuilder, Signature, TrapCode, Value, types};
use cranelift_codegen::isa::CallConv;
use instance::body::SymbolId;
use instance::mir::{BlockId, Operand};
use instance::terminator::{SwitchCase, TerminatorKind};

use super::call::CallTerm;
use super::{Lowered, Lowerer, construct, ensure, unsupported};
use crate::abi::Passing;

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
            TerminatorKind::Resume => self.resume(),
            TerminatorKind::Abort(symbol) => self.abort(*symbol),
            TerminatorKind::Call {
                callee,
                args,
                destination,
                target,
                unwind,
            } => self.call(
                callee,
                &CallTerm {
                    args,
                    destination,
                    target: *target,
                    unwind: *unwind,
                },
            ),
        }
    }

    pub(super) fn block_of(&self, id: BlockId) -> Lowered<Block> {
        let index = usize::try_from(id.0).map_err(|_| construct("control-flow"))?;
        self.blocks.get(index).copied().ok_or_else(unsupported)
    }

    pub(super) fn goto(&mut self, id: BlockId) -> Lowered<()> {
        let target = self.block_of(id)?;
        self.builder.ins().jump(target, &[]);
        Ok(())
    }

    fn switch(&mut self, value: &Operand, cases: &[SwitchCase], otherwise: BlockId) -> Lowered<()> {
        let tested = self.value(value)?;
        let ty = self.type_of(tested);
        ensure(ty.is_int())?;
        for case in cases {
            let target = self.block_of(case.target)?;
            let expected = self.int_const(ty, case.value)?;
            let hit = self.builder.ins().icmp(IntCC::Equal, tested, expected);
            let next = self.builder.create_block();
            self.builder.ins().brif(hit, target, &[], next, &[]);
            self.builder.switch_to_block(next);
        }
        self.goto(otherwise)
    }

    fn return_local(&mut self) -> Lowered<()> {
        let values = self.return_values()?;
        let returns = &self.builder.func.signature.returns;
        ensure(values.len() == returns.len())?;
        let types: Vec<_> = returns.iter().map(|param| param.value_type).collect();
        ensure(
            values
                .iter()
                .zip(types)
                .all(|(value, ty)| self.type_of(*value) == ty),
        )?;
        self.builder.ins().return_(&values);
        Ok(())
    }

    fn return_values(&mut self) -> Lowered<Vec<Value>> {
        let signature = self.signature;
        match &signature.ret {
            Passing::Ignore | Passing::Indirect => Ok(Vec::new()),
            Passing::Promoted { .. } => Err(construct("return")),
            Passing::Direct => Ok(vec![self.read_local(0)?.scalar(construct("return"))?]),
            Passing::Pair => {
                let (first, second) = self.read_local(0)?.pair(construct("return"))?;
                Ok(vec![first, second])
            }
            Passing::Cast(plan) => {
                let value = self.read_local(0)?;
                let id = self.local_layout(0)?;
                self.gather(plan, value, id)
            }
        }
    }

    pub(super) fn trap(&mut self) -> Lowered<()> {
        let code = TrapCode::user(1).ok_or_else(unsupported)?;
        self.builder.ins().trap(code);
        Ok(())
    }

    /// Calls a function that never returns, such as `panic_cannot_unwind`.
    pub(super) fn abort(&mut self, symbol: SymbolId) -> Lowered<()> {
        let signature = Signature::new(CallConv::SystemV);
        let function = self.import_symbol(symbol, signature)?;
        self.builder.ins().call(function, &[]);
        self.trap()
    }

    /// Continues unwinding with the exception object of the landing pad.
    fn resume(&mut self) -> Lowered<()> {
        let exception = self
            .builder
            .try_use_var(self.exception)
            .map_err(|_| construct("unwind"))?;
        let pointer = AbiParam::new(types::I64);
        self.call_runtime("_Unwind_Resume", &[pointer], &[], &[exception])?;
        self.trap()
    }
}
