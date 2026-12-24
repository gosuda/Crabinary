//! Lowering of drop terminators to B5 call statements.

use rustc_middle::mir::{
    Body as MirBody, Place as MirPlace, Terminator as MirTerminator,
    TerminatorKind as MirTerminatorKind,
};
use rustc_middle::ty::{self, Ty};

use instance::abi::AbiId;
use instance::body::SymbolKind;
use instance::mir::{Block, BlockId, CastKind, LocalId, Operand, Place, Rvalue, Statement};
use instance::terminator::{Callee, SwitchCase, Terminator, TerminatorKind, UnwindAction};

use super::super::Projection;
use super::super::error::ProjectError;
use super::call::Prefix;
use super::place::place_type;
use super::{BlockContext, block_id, push_local};

/// One drop terminator: the dropped place, its drop glue and its edges.
struct DropSite<'a, 'tcx> {
    place: &'a MirPlace<'tcx>,
    glue: ty::Instance<'tcx>,
    target: BlockId,
    unwind: UnwindAction,
}

/// The vtable callee of a `dyn` drop.
struct VtableDrop {
    abi: AbiId,
    data: Place,
    pointer: Place,
}

impl<'tcx> Projection<'tcx> {
    pub(super) fn drop_terminator(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        terminator: &MirTerminator<'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<(Vec<Statement>, Terminator), ProjectError> {
        let MirTerminatorKind::Drop {
            place,
            target,
            unwind,
            drop: None,
            ..
        } = &terminator.kind
        else {
            return Err(ProjectError::Unsupported(
                "async drop or non-drop terminator",
            ));
        };
        let loc = self.source_loc(tables, terminator.source_info.span)?;
        let ty = place_type(body, place)?;
        let glue = ty::Instance::resolve_drop_glue(self.tcx, ty);
        let target = block_id(*target)?;
        if is_noop(glue) {
            let kind = TerminatorKind::Goto(target);
            return Ok((Vec::new(), Terminator { loc, kind }));
        }
        let site = DropSite {
            place,
            glue,
            target,
            unwind: self.unwind_action(tables, *unwind)?,
        };
        let mut prefix = Prefix {
            context,
            statements: Vec::new(),
            loc,
        };
        let kind = if matches!(ty.kind(), ty::Dynamic(..)) {
            self.virtual_drop(tables, body, (site, ty), &mut prefix)?
        } else {
            self.glue_call(tables, body, &site, &mut prefix)?
        };
        Ok((prefix.statements, Terminator { loc, kind }))
    }

    /// Calls the drop glue with the address of the dropped place.
    fn glue_call(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        site: &DropSite<'_, 'tcx>,
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<TerminatorKind, ProjectError> {
        let abi = self.fn_abi(tables, site.glue)?;
        let record = usize::try_from(abi.0)
            .ok()
            .and_then(|index| tables.abis.get(index))
            .ok_or(ProjectError::Unsupported("drop ABI record"))?;
        let arg_layout = record
            .args
            .first()
            .ok_or(ProjectError::Unsupported(
                "drop ABI has no pointer argument",
            ))?
            .layout;
        let ret_layout = record.ret.layout;
        let source = self.place(tables, body, site.place)?;
        let pointer = prefix.temp(arg_layout, Rvalue::AddressOf(source))?;
        let destination = Place {
            local: LocalId(push_local(prefix.context.locals, ret_layout)?),
            projection: Vec::new(),
        };
        let name = self.tcx.symbol_name(site.glue).name.to_owned();
        let symbol = Projection::symbol_id(tables, name, SymbolKind::Function, false);
        Ok(TerminatorKind::Call {
            callee: Callee::Direct { symbol, abi },
            args: vec![Operand::Copy(pointer)],
            destination,
            target: Some(site.target),
            unwind: site.unwind,
        })
    }

    /// Calls `drop_in_place` through the vtable of a `dyn` value, when its slot
    /// is not null.
    fn virtual_drop(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (site, ty): (DropSite<'_, 'tcx>, Ty<'tcx>),
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<TerminatorKind, ProjectError> {
        let wide = Ty::new_mut_ptr(self.tcx, ty);
        let wide = self.layout_id(&mut tables.layouts, wide)?;
        let source = self.place(tables, body, site.place)?;
        let receiver = prefix.temp(wide, Rvalue::AddressOf(source))?;
        let instance = ty::Instance {
            def: ty::InstanceKind::Virtual(site.glue.def_id(), 0),
            args: site.glue.args,
        };
        let abi = self.virtual_abi(tables, instance)?;
        let (data, pointer) = self.vtable_slot(tables, receiver, 0, prefix)?;
        let callee = VtableDrop { abi, data, pointer };
        self.call_present_drop(tables, (site, callee), prefix)
    }

    /// Switches on a null vtable slot and otherwise calls it in a new block.
    fn call_present_drop(
        &mut self,
        tables: &mut super::super::Tables,
        (site, VtableDrop { abi, data, pointer }): (DropSite<'_, 'tcx>, VtableDrop),
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<TerminatorKind, ProjectError> {
        let usize_layout = self.layout_id(&mut tables.layouts, self.tcx.types.usize)?;
        let address = prefix.temp(
            usize_layout,
            Rvalue::Cast {
                kind: CastKind::PtrToAddress,
                operand: Operand::Copy(pointer.clone()),
                layout: usize_layout,
            },
        )?;
        let unit = self.layout_id(&mut tables.layouts, self.tcx.types.unit)?;
        let destination = Place {
            local: LocalId(push_local(prefix.context.locals, unit)?),
            projection: Vec::new(),
        };
        let call = prefix.context.push_block(Block {
            statements: Vec::new(),
            terminator: Terminator {
                loc: prefix.loc,
                kind: TerminatorKind::Call {
                    callee: Callee::Indirect {
                        pointer: Operand::Copy(pointer),
                        abi,
                    },
                    args: vec![Operand::Copy(data)],
                    destination,
                    target: Some(site.target),
                    unwind: site.unwind,
                },
            },
            cleanup: prefix.context.cleanup,
        })?;
        Ok(TerminatorKind::Switch {
            value: Operand::Copy(address),
            cases: vec![SwitchCase {
                value: 0,
                target: site.target,
            }],
            otherwise: call,
        })
    }
}

/// Whether the glue drops nothing.
fn is_noop(glue: ty::Instance<'_>) -> bool {
    matches!(
        glue.def,
        ty::InstanceKind::Shim(ty::ShimKind::DropGlue(_, None))
    )
}
