//! Function and shim projection from monomorphic MIR to [`instance::body::Code`].

use std::collections::BTreeSet;

use instance::body::{BodyKind, Code};
use instance::layout::{LayoutId, LayoutTable};
use instance::mir::{
    Block, BlockId, LocalId, Operand, Place, Rvalue, SourceLoc, Statement, StatementKind,
};
use instance::record::RawInstance;
use instance::terminator::{Terminator, TerminatorKind};
use receipt::capability::Capability;
use receipt::keys::Pin;
use rustc_hir::def_id::DefId;
use rustc_middle::mir::{self, traversal};
use rustc_middle::ty::{self, Instance, Ty, TyCtxt};

use super::ProjectionError;
use super::abi::intern_instance_abi;
use super::constant::intern_const_value;
use super::layout::intern_layout;
use super::mir::lower_statement;
use super::tables::{BodyTables, ItemMeta};
use super::terminator::lower_terminator;

/// State shared while lowering one monomorphic MIR body into B5 [`Code`].
pub(super) struct FnLowerer<'a, 'tcx> {
    pub(super) tables: &'a mut BodyTables<'tcx>,
    pub(super) instance: Instance<'tcx>,
    pub(super) mir: &'tcx mir::Body<'tcx>,
    pub(super) locals: Vec<LayoutId>,
    pub(super) local_map: Vec<LocalId>,
    pub(super) caller_location: Option<LocalId>,
    pub(super) blocks: Vec<Block>,
    pub(super) extra_blocks: Vec<Block>,
}

impl<'tcx> FnLowerer<'_, 'tcx> {
    pub(super) fn alloc_temp(&mut self, ty: Ty<'tcx>) -> Result<LocalId, ProjectionError> {
        let layout = intern_layout(self.tables, ty)?;
        self.alloc_temp_layout(layout)
    }

    pub(super) fn alloc_temp_layout(
        &mut self,
        layout: LayoutId,
    ) -> Result<LocalId, ProjectionError> {
        let index = u32::try_from(self.locals.len())
            .map_err(|_| ProjectionError::unknown("local table overflow"))?;
        self.locals.push(layout);
        Ok(LocalId(index))
    }

    pub(super) fn push_extra_block(&mut self, block: Block) -> Result<BlockId, ProjectionError> {
        let total = self
            .mir
            .basic_blocks
            .len()
            .checked_add(self.extra_blocks.len())
            .ok_or_else(|| ProjectionError::unknown("basic block count overflow"))?;
        let index = u32::try_from(total)
            .map_err(|_| ProjectionError::unknown("basic block index overflow"))?;
        self.extra_blocks.push(block);
        Ok(BlockId(index))
    }

    pub(super) fn mono_ty(&self, ty: Ty<'tcx>) -> Ty<'tcx> {
        self.tables.monomorphize(self.instance, ty)
    }

    pub(super) fn operand_ty(&self, operand: &mir::Operand<'tcx>) -> Ty<'tcx> {
        self.mono_ty(operand.ty(&self.mir.local_decls, self.tables.tcx))
    }

    pub(super) fn place_ty(&self, place: mir::Place<'tcx>) -> Ty<'tcx> {
        self.mono_ty(place.ty(&self.mir.local_decls, self.tables.tcx).ty)
    }

    pub(super) fn loc(&mut self, info: mir::SourceInfo) -> Result<SourceLoc, ProjectionError> {
        self.tables.source_loc(self.mir.span, info.span)
    }

    pub(super) fn caller_location_operand(
        &mut self,
        info: mir::SourceInfo,
    ) -> Result<Operand, ProjectionError> {
        let caller = self.caller_location.map(|local| {
            Ok(Operand::Copy(Place {
                local,
                projection: Vec::new(),
            }))
        });
        let tcx = self.tables.tcx;
        let span = match self.mir.caller_location_span(info, caller, tcx, Err) {
            Ok(operand) => return Ok(operand),
            Err(span) => span,
        };
        let const_val = tcx.span_as_caller_location(span);
        let loc_ty = self.tables.tcx.caller_location_ty();
        let const_id = intern_const_value(self.tables, loc_ty, const_val)?;
        Ok(Operand::Constant(const_id))
    }
}

/// Projects one monomorphic function or shim instance into a [`RawInstance`].
pub(super) fn project_instance<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: Instance<'tcx>,
    (meta, pin): (ItemMeta, &Pin),
    required: &mut BTreeSet<Capability>,
) -> Result<(RawInstance, Vec<DefId>), ProjectionError> {
    let mut tables = BodyTables::new(tcx);
    let mir = tcx.instance_mir(instance.def);
    super::mir::record_requirements(tcx, instance, mir, required);
    let kind = match lower_code(&mut tables, instance, mir) {
        Ok(kind) => kind,
        Err(error) => {
            crate::detect::abi_capabilities(&LayoutTable(tables.layouts), &tables.abis, required);
            super::mir::record_assembly(tcx, instance, mir, required);
            return Err(error);
        }
    };
    let imported_statics = std::mem::take(&mut tables.imported_statics);
    Ok((tables.into_raw_instance(pin, kind, meta), imported_statics))
}

fn lower_code<'tcx>(
    tables: &mut BodyTables<'tcx>,
    instance: Instance<'tcx>,
    mir: &'tcx mir::Body<'tcx>,
) -> Result<BodyKind, ProjectionError> {
    let abi_id = intern_instance_abi(tables, instance, ty::List::empty())?;
    let abi_arg_layouts: Vec<LayoutId> = tables.abis[abi_id.0 as usize]
        .args
        .iter()
        .map(|arg| arg.layout)
        .collect();
    let ret_layout = tables.abis[abi_id.0 as usize].ret.layout;
    let mut lowerer = build_lowerer(tables, instance, mir, ret_layout, &abi_arg_layouts)?;
    let prelude = build_spread_prelude(&mut lowerer)?;
    lower_all_blocks(&mut lowerer, prelude)?;
    let arg_count = u32::try_from(abi_arg_layouts.len())
        .map_err(|_| ProjectionError::unknown("ABI argument count overflow"))?;
    let mut blocks = lowerer.blocks;
    blocks.extend(lowerer.extra_blocks);
    let code = Code {
        abi: abi_id,
        locals: lowerer.locals,
        arg_count,
        blocks,
    };
    let kind = if matches!(instance.def, ty::InstanceKind::Item(_)) {
        BodyKind::Function(code)
    } else {
        BodyKind::Shim(code)
    };
    Ok(kind)
}

fn build_lowerer<'a, 'tcx>(
    tables: &'a mut BodyTables<'tcx>,
    instance: Instance<'tcx>,
    mir: &'tcx mir::Body<'tcx>,
    ret_layout: LayoutId,
    abi_args: &[LayoutId],
) -> Result<FnLowerer<'a, 'tcx>, ProjectionError> {
    let mut locals = Vec::with_capacity(1 + abi_args.len() + mir.local_decls.len());
    locals.push(ret_layout);
    locals.extend_from_slice(abi_args);
    let mut local_map = vec![LocalId(0); mir.local_decls.len()];
    let mut abi_cursor = 1u32;
    for arg_local in mir.args_iter() {
        abi_cursor = map_arg_local(
            tables,
            instance,
            mir,
            arg_local,
            abi_cursor,
            &mut locals,
            &mut local_map,
        )?;
    }
    let caller_location = if instance.def.requires_caller_location(tables.tcx) {
        let loc = LocalId(abi_cursor);
        abi_cursor = abi_cursor.saturating_add(1);
        Some(loc)
    } else {
        None
    };
    if usize::try_from(abi_cursor.saturating_sub(1)).ok() != Some(abi_args.len()) {
        return Err(ProjectionError::unknown(
            "projected argument count disagrees with FnAbi",
        ));
    }
    for var_local in mir.vars_and_temps_iter() {
        let ty = tables.monomorphize(instance, mir.local_decls[var_local].ty);
        let layout = intern_layout(tables, ty)?;
        let id = push_local(&mut locals, layout)?;
        local_map[var_local.as_usize()] = id;
    }
    Ok(FnLowerer {
        tables,
        instance,
        mir,
        locals,
        local_map,
        caller_location,
        blocks: Vec::with_capacity(mir.basic_blocks.len()),
        extra_blocks: Vec::new(),
    })
}

fn map_arg_local<'tcx>(
    tables: &mut BodyTables<'tcx>,
    instance: Instance<'tcx>,
    mir: &'tcx mir::Body<'tcx>,
    local: mir::Local,
    abi_cursor: u32,
    locals: &mut Vec<LayoutId>,
    local_map: &mut [LocalId],
) -> Result<u32, ProjectionError> {
    let arg_ty = tables.monomorphize(instance, mir.local_decls[local].ty);
    if mir.spread_arg == Some(local) {
        let ty::Tuple(elements) = *arg_ty.kind() else {
            return Err(ProjectionError::unknown("spread_arg local is not a tuple"));
        };
        let tuple_layout = intern_layout(tables, arg_ty)?;
        local_map[local.as_usize()] = push_local(locals, tuple_layout)?;
        let span = u32::try_from(elements.len())
            .map_err(|_| ProjectionError::unknown("spread tuple arity overflow"))?;
        return abi_cursor
            .checked_add(span)
            .ok_or_else(|| ProjectionError::unknown("ABI argument index overflow"));
    }
    local_map[local.as_usize()] = LocalId(abi_cursor);
    abi_cursor
        .checked_add(1)
        .ok_or_else(|| ProjectionError::unknown("ABI argument index overflow"))
}

fn push_local(locals: &mut Vec<LayoutId>, layout: LayoutId) -> Result<LocalId, ProjectionError> {
    let index = u32::try_from(locals.len())
        .map_err(|_| ProjectionError::unknown("local table overflow"))?;
    locals.push(layout);
    Ok(LocalId(index))
}

fn build_spread_prelude(
    lowerer: &mut FnLowerer<'_, '_>,
) -> Result<Vec<Statement>, ProjectionError> {
    let Some(spread_local) = lowerer.mir.spread_arg else {
        return Ok(Vec::new());
    };
    let spread_ty = lowerer.mono_ty(lowerer.mir.local_decls[spread_local].ty);
    let ty::Tuple(elements) = *spread_ty.kind() else {
        return Err(ProjectionError::unknown("spread_arg local is not a tuple"));
    };
    let mut start_abi = 1u32;
    for arg in lowerer.mir.args_iter() {
        if arg == spread_local {
            break;
        }
        start_abi = start_abi.saturating_add(1);
    }
    let count = u32::try_from(elements.len())
        .map_err(|_| ProjectionError::unknown("spread tuple arity overflow"))?;
    let fields: Vec<Operand> = (0..count)
        .map(|offset| {
            Operand::Move(Place {
                local: LocalId(start_abi + offset),
                projection: Vec::new(),
            })
        })
        .collect();
    let loc = lowerer
        .tables
        .source_loc(lowerer.mir.span, lowerer.mir.span)?;
    let place = Place {
        local: lowerer.local_map[spread_local.as_usize()],
        projection: Vec::new(),
    };
    Ok(vec![Statement {
        loc,
        kind: StatementKind::Assign {
            place,
            value: Rvalue::Aggregate {
                variant: 0,
                union_field: None,
                fields,
            },
        },
    }])
}

fn lower_all_blocks(
    lowerer: &mut FnLowerer<'_, '_>,
    mut entry_prelude: Vec<Statement>,
) -> Result<(), ProjectionError> {
    let reachable =
        traversal::mono_reachable_as_bitset(lowerer.mir, lowerer.tables.tcx, lowerer.instance);
    let uninhabited_arg = has_uninhabited_arg(lowerer)?;
    for (bb, bb_data) in lowerer.mir.basic_blocks.iter_enumerated() {
        let initial = if bb.as_usize() == 0 {
            std::mem::take(&mut entry_prelude)
        } else {
            Vec::new()
        };
        let block = if uninhabited_arg || !reachable.contains(bb) {
            unreachable_block(lowerer, bb_data.is_cleanup)?
        } else {
            lower_reachable_block(lowerer, bb_data, initial)?
        };
        lowerer.blocks.push(block);
    }
    Ok(())
}

fn unreachable_block(
    lowerer: &mut FnLowerer<'_, '_>,
    cleanup: bool,
) -> Result<Block, ProjectionError> {
    let loc = lowerer
        .tables
        .source_loc(lowerer.mir.span, lowerer.mir.span)?;
    Ok(Block {
        statements: Vec::new(),
        terminator: Terminator {
            loc,
            kind: TerminatorKind::Unreachable,
        },
        cleanup,
    })
}

fn lower_reachable_block<'tcx>(
    lowerer: &mut FnLowerer<'_, 'tcx>,
    bb_data: &mir::BasicBlockData<'tcx>,
    mut statements: Vec<Statement>,
) -> Result<Block, ProjectionError> {
    for stmt in &bb_data.statements {
        lower_statement(lowerer, stmt, &mut statements)?;
    }
    let terminator = lower_terminator(lowerer, bb_data, &mut statements)?;
    Ok(Block {
        statements,
        terminator,
        cleanup: bb_data.is_cleanup,
    })
}

fn has_uninhabited_arg(lowerer: &FnLowerer<'_, '_>) -> Result<bool, ProjectionError> {
    for arg in lowerer.mir.args_iter() {
        let ty = lowerer.mono_ty(lowerer.mir.local_decls[arg].ty);
        let layout = super::layout::layout_of(lowerer.tables, ty)?;
        if layout.is_uninhabited() {
            return Ok(true);
        }
    }
    Ok(false)
}
