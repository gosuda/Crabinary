//! Assertion terminator lowering: branch on the condition and call the panic lang item.

use rustc_attr_ir::LangItem;
use rustc_middle::mir::{
    AssertKind, AssertMessage, Body as MirBody, InlineAsmMacro, InlineAsmOperand,
    TerminatorKind as MirTerminatorKind,
};
use rustc_middle::ty;

use instance::body::SymbolKind;
use instance::mir::{Block, Operand};
use instance::terminator::{Callee, SwitchCase, Terminator, TerminatorKind};

use super::super::Projection;
use super::super::error::ProjectError;
use super::{AssertTerm, BlockContext, block_id};

impl<'tcx> Projection<'tcx> {
    pub(super) fn record_assembly(
        &mut self,
        body: &MirBody<'tcx>,
        reachable: impl Iterator<Item = rustc_middle::mir::BasicBlock>,
    ) {
        let assembly = reachable
            .filter_map(|index| body.basic_blocks[index].terminator.as_ref())
            .map(|terminator| &terminator.kind)
            .filter(|kind| matches!(kind, MirTerminatorKind::InlineAsm { .. }));
        self.required
            .extend(assembly.map(|kind| ProjectError::unsupported_terminator(kind).capability()));
    }

    pub(super) fn assert_terminator(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        term: &AssertTerm<'_, 'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<Terminator, ProjectError> {
        let cond = self.operand(tables, body, term.cond)?;
        let location = self.location_at(tables, body, (term.info, context.caller))?;
        let (lang_item, args) = self.assert_call(tables, body, term.msg, location)?;
        let def_id = self.tcx.require_lang_item(lang_item, term.info.span);
        let symbol = self.symbol_for_def(tables, def_id, SymbolKind::Function);
        let abi = self.fn_abi(tables, ty::Instance::mono(self.tcx, def_id))?;
        let unwind = self.unwind_action(tables, *term.unwind)?;
        let panic_block = context.push_block(Block {
            statements: Vec::new(),
            terminator: Terminator {
                loc: term.loc,
                kind: TerminatorKind::Call {
                    callee: Callee::Direct { symbol, abi },
                    args,
                    destination: instance::mir::Place {
                        local: context.panic_local,
                        projection: Vec::new(),
                    },
                    target: None,
                    unwind,
                },
            },
            cleanup: false,
        })?;
        let target = block_id(*term.target)?;
        Ok(Terminator {
            loc: term.loc,
            kind: TerminatorKind::Switch {
                value: cond,
                cases: vec![SwitchCase {
                    value: u128::from(term.expected),
                    target,
                }],
                otherwise: panic_block,
            },
        })
    }

    fn assert_call(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        msg: &AssertMessage<'tcx>,
        location: Operand,
    ) -> Result<(LangItem, Vec<Operand>), ProjectError> {
        match msg {
            AssertKind::BoundsCheck { len, index } => Ok((
                LangItem::PanicBoundsCheck,
                vec![
                    self.operand(tables, body, index)?,
                    self.operand(tables, body, len)?,
                    location,
                ],
            )),
            AssertKind::MisalignedPointerDereference { required, found } => Ok((
                LangItem::PanicMisalignedPointerDereference,
                vec![
                    self.operand(tables, body, required)?,
                    self.operand(tables, body, found)?,
                    location,
                ],
            )),
            AssertKind::InvalidEnumConstruction(source) => Ok((
                LangItem::PanicInvalidEnumConstruction,
                vec![self.operand(tables, body, source)?, location],
            )),
            msg => Ok((msg.panic_function(), vec![location])),
        }
    }

    pub(super) fn special_terminator_kind(
        &mut self,
        tables: &mut super::super::Tables,
        kind: &MirTerminatorKind<'tcx>,
    ) -> Result<TerminatorKind, ProjectError> {
        match kind {
            MirTerminatorKind::UnwindTerminate(reason) => {
                Ok(TerminatorKind::Abort(Projection::symbol_id(
                    tables,
                    self.terminate_symbol(*reason),
                    SymbolKind::Function,
                    false,
                )))
            }
            _ => Err(ProjectError::unsupported_terminator(kind)),
        }
    }
}

impl ProjectError {
    fn unsupported_terminator(kind: &MirTerminatorKind<'_>) -> Self {
        Self::Unsupported(match kind {
            MirTerminatorKind::Yield { .. } => "coroutine-yield",
            MirTerminatorKind::CoroutineDrop => "coroutine-drop",
            MirTerminatorKind::TailCall { .. } => "tail-call",
            MirTerminatorKind::InlineAsm {
                asm_macro,
                operands,
                targets,
                ..
            } => assembly_construct(*asm_macro, operands, targets.len()),
            _ => "MIR terminator",
        })
    }
}

fn assembly_construct(
    asm_macro: InlineAsmMacro,
    operands: &[InlineAsmOperand<'_>],
    target_count: usize,
) -> &'static str {
    if asm_macro == InlineAsmMacro::NakedAsm {
        return "naked-asm";
    }
    if operands
        .iter()
        .any(|op| matches!(op, InlineAsmOperand::Label { .. }))
    {
        return "asm-label-operand";
    }
    if target_count > 1 {
        return "asm-multiple-targets";
    }
    "inline-asm"
}

#[cfg(test)]
mod tests {
    use rustc_middle::mir::{
        InlineAsmMacro, InlineAsmOperand, Local, Operand, Place,
        TerminatorKind as MirTerminatorKind,
    };

    use super::{ProjectError, assembly_construct};

    #[test]
    fn unsupported_control_flow_cannot_take_an_ordinary_assembly_grant() {
        check_control_flow();
    }

    fn check_control_flow() {
        let tail = MirTerminatorKind::TailCall {
            func: Operand::Copy(Place::from(Local::from_u32(1))),
            args: Box::new([]),
            fn_span: rustc_span::DUMMY_SP,
        };
        assert_eq!(
            ProjectError::unsupported_terminator(&tail)
                .capability()
                .name(),
            "tail-calls",
        );

        let empty: &[InlineAsmOperand<'_>] = &[];
        let label = [InlineAsmOperand::Label { target_index: 0 }];
        let cases: [(InlineAsmMacro, &[InlineAsmOperand<'_>], usize, &str); 4] = [
            (InlineAsmMacro::Asm, empty, 1, "inline-asm"),
            (InlineAsmMacro::Asm, empty, 2, "unknown"),
            (InlineAsmMacro::Asm, &label, 1, "unknown"),
            (InlineAsmMacro::NakedAsm, empty, 0, "unknown"),
        ];
        for (asm_macro, operands, target_count, expected) in cases {
            assert_eq!(
                ProjectError::Unsupported(assembly_construct(asm_macro, operands, target_count,))
                    .capability()
                    .name(),
                expected,
            );
        }
    }
}
