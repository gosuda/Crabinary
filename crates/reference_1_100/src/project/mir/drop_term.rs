//! Lowering of drop terminators to B5 call statements.

use rustc_middle::mir::{
    Body as MirBody, Terminator as MirTerminator, TerminatorKind as MirTerminatorKind,
};
use rustc_middle::ty;

use instance::body::SymbolKind;
use instance::layout::LayoutId;
use instance::mir::{LocalId, Operand, Place, Rvalue, Statement, StatementKind};
use instance::terminator::{Callee, Terminator, TerminatorKind};

use super::super::Projection;
use super::super::error::ProjectError;
use super::place::place_type;
use super::{block_id, push_local};

fn local(index: u32) -> LocalId {
    LocalId(index)
}

impl<'tcx> Projection<'tcx> {
    pub(super) fn drop_terminator(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        terminator: &MirTerminator<'tcx>,
        locals: &mut Vec<LayoutId>,
    ) -> Result<(Vec<Statement>, Terminator), ProjectError> {
        let MirTerminatorKind::Drop {
            place,
            target,
            drop: async_drop,
            ..
        } = &terminator.kind
        else {
            return Err(ProjectError::Unsupported("non-drop terminator"));
        };
        if async_drop.is_some() {
            return Err(ProjectError::Unsupported("async drop terminator"));
        }
        let loc = self.source_loc(tables, terminator.source_info.span)?;
        let ty = place_type(body, place)?;
        let drop_fn = ty::Instance::resolve_drop_glue(self.tcx, ty);
        if matches!(
            drop_fn.def,
            ty::InstanceKind::Shim(ty::ShimKind::DropGlue(_, None))
        ) {
            return Ok((
                Vec::new(),
                Terminator {
                    loc,
                    kind: TerminatorKind::Goto(block_id(*target)?),
                },
            ));
        }
        self.drop_call(tables, body, terminator, drop_fn, locals)
    }

    fn drop_call(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        terminator: &MirTerminator<'tcx>,
        drop_fn: ty::Instance<'tcx>,
        locals: &mut Vec<LayoutId>,
    ) -> Result<(Vec<Statement>, Terminator), ProjectError> {
        let MirTerminatorKind::Drop {
            place,
            target,
            unwind,
            ..
        } = &terminator.kind
        else {
            return Err(ProjectError::Unsupported("non-drop terminator"));
        };
        let loc = self.source_loc(tables, terminator.source_info.span)?;
        let abi = self.fn_abi(tables, drop_fn)?;
        let mut prefix = Vec::new();
        let (pointer_place, destination) = Self::drop_locals(tables, locals, abi)?;
        let source = self.place(tables, body, place)?;
        prefix.push(Statement {
            loc,
            kind: StatementKind::Assign {
                place: pointer_place.clone(),
                value: Rvalue::AddressOf(source),
            },
        });
        let symbol = Projection::symbol_id(
            tables,
            self.tcx.symbol_name(drop_fn).name.to_owned(),
            SymbolKind::Function,
            false,
        );
        let unwind = Self::unwind_action(tables, *unwind)?;
        Ok((
            prefix,
            Terminator {
                loc,
                kind: TerminatorKind::Call {
                    callee: Callee::Direct { symbol, abi },
                    args: vec![Operand::Copy(pointer_place)],
                    destination,
                    target: Some(block_id(*target)?),
                    unwind,
                },
            },
        ))
    }

    fn drop_locals(
        tables: &mut super::super::Tables,
        locals: &mut Vec<LayoutId>,
        abi: instance::abi::AbiId,
    ) -> Result<(Place, Place), ProjectError> {
        let index = usize::try_from(abi.0)
            .map_err(|_| ProjectError::Unsupported("abi index above usize"))?;
        let record = tables
            .abis
            .get(index)
            .ok_or(ProjectError::Unsupported("drop ABI record"))?;
        let arg_layout = record
            .args
            .first()
            .ok_or(ProjectError::Unsupported(
                "drop ABI has no pointer argument",
            ))?
            .layout;
        let ret_layout = record.ret.layout;
        let pointer = Place {
            local: local(push_local(locals, arg_layout)?),
            projection: Vec::new(),
        };
        let destination = Place {
            local: local(push_local(locals, ret_layout)?),
            projection: Vec::new(),
        };
        Ok((pointer, destination))
    }
}
