//! Coroutine upvars belong to the outer layout, not the `Unresumed` variant.

use instance::mir::{Rvalue, SourceLoc, Statement, StatementKind};
use rustc_abi::{FIRST_VARIANT, FieldIdx};
use rustc_middle::mir;

use super::super::ProjectionError;
use super::super::function::FnLowerer;
use super::{lower_operand, lower_place};

pub(super) fn lower_captures<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    (place, fields): (mir::Place<'tcx>, &[mir::Operand<'tcx>]),
    out: &mut Vec<Statement>,
) -> Result<(), ProjectionError> {
    let tcx = cx.tables.tcx;
    for (index, operand) in fields.iter().enumerate() {
        let ty = operand.ty(&cx.mir.local_decls, tcx);
        let field = tcx.mk_place_field(place, FieldIdx::from_usize(index), ty);
        let kind = StatementKind::Assign {
            place: lower_place(cx, field)?,
            value: Rvalue::Use(lower_operand(cx, operand)?),
        };
        out.push(Statement { loc, kind });
    }
    let kind = StatementKind::SetDiscriminant {
        place: lower_place(cx, place)?,
        variant: FIRST_VARIANT.as_u32(),
    };
    out.push(Statement { loc, kind });
    Ok(())
}
