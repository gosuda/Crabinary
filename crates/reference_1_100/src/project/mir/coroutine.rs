//! Coroutine construction. The upvars of a coroutine are fields of the outer
//! layout, not of its `Unresumed` variant, so a capturing aggregate becomes one
//! assignment per upvar followed by the discriminant.

use rustc_abi::{FIRST_VARIANT, FieldIdx};
use rustc_middle::mir::{
    AggregateKind, Body as MirBody, Operand as MirOperand, Place as MirPlace, Rvalue as MirRvalue,
    Statement as MirStatement, StatementKind as MirStatementKind,
};

use instance::mir::{Rvalue, SourceLoc, Statement, StatementKind};

use super::super::Projection;
use super::super::error::ProjectError;
use super::place::variant_u32;

impl<'tcx> Projection<'tcx> {
    /// Appends the B5 form of one MIR statement.
    pub(super) fn push_statement(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        statement: &MirStatement<'tcx>,
        out: &mut Vec<Statement>,
    ) -> Result<(), ProjectError> {
        let Some((place, fields)) = Self::coroutine_parts(statement) else {
            out.extend(self.statement(tables, body, statement)?);
            return Ok(());
        };
        let loc = self.source_loc(tables, statement.source_info.span)?;
        self.coroutine_assign(tables, body, place, fields, loc, out)
    }

    fn coroutine_parts<'a>(
        statement: &'a MirStatement<'tcx>,
    ) -> Option<(&'a MirPlace<'tcx>, &'a [MirOperand<'tcx>])> {
        let MirStatementKind::Assign(assign) = &statement.kind else {
            return None;
        };
        let (place, MirRvalue::Aggregate(kind, fields)) = &**assign else {
            return None;
        };
        if !matches!(**kind, AggregateKind::Coroutine(_, _)) || fields.is_empty() {
            return None;
        }
        Some((place, &fields.raw))
    }

    fn coroutine_assign(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        place: &MirPlace<'tcx>,
        fields: &[MirOperand<'tcx>],
        loc: SourceLoc,
        out: &mut Vec<Statement>,
    ) -> Result<(), ProjectError> {
        for (index, operand) in fields.iter().enumerate() {
            let ty = operand.ty(body, self.tcx);
            let field = self
                .tcx
                .mk_place_field(*place, FieldIdx::from_usize(index), ty);
            let kind = StatementKind::Assign {
                place: self.place(tables, body, &field)?,
                value: Rvalue::Use(self.operand(tables, body, operand)?),
            };
            out.push(Statement { loc, kind });
        }
        let kind = StatementKind::SetDiscriminant {
            place: self.place(tables, body, place)?,
            variant: variant_u32(FIRST_VARIANT),
        };
        out.push(Statement { loc, kind });
        Ok(())
    }
}
