//! Assertion terminator lowering: branch on the condition and call the panic lang item.

use rustc_attr_ir::LangItem;
use rustc_middle::mir::{AssertKind, AssertMessage, Body as MirBody};
use rustc_middle::ty;

use instance::body::SymbolKind;
use instance::mir::{Block, BlockId, Operand};
use instance::terminator::{Callee, SwitchCase, Terminator, TerminatorKind};

use super::super::Projection;
use super::super::error::ProjectError;
use super::{AssertTerm, BlockContext, block_id};

impl<'tcx> Projection<'tcx> {
    pub(super) fn assert_terminator(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        term: &AssertTerm<'_, 'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<Terminator, ProjectError> {
        let cond = self.operand(tables, body, term.cond)?;
        let location_ty = self.tcx.caller_location_ty();
        let location =
            rustc_middle::mir::Const::Val(self.tcx.span_as_caller_location(term.span), location_ty);
        let location = Operand::Constant(self.constant_id(tables, location)?);
        let (lang_item, args) = self.assert_call(tables, body, term.msg, location)?;
        let def_id = self.tcx.require_lang_item(lang_item, term.span);
        let symbol = self.symbol_for_def(tables, def_id, SymbolKind::Function);
        let abi = self.fn_abi(tables, ty::Instance::mono(self.tcx, def_id))?;
        let unwind = Self::unwind_action(tables, *term.unwind)?;
        let panic_block = BlockId(context.next_block_id);
        context.next_block_id = context
            .next_block_id
            .checked_add(1)
            .ok_or(ProjectError::Unsupported("too many blocks"))?;
        context.pending_blocks.push(Block {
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
        });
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
}
