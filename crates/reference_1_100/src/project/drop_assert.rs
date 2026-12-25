//! Static drop, dynamic vtable drop, and panic assert terminator lowering.

use instance::mir::{Block, BlockId, CastKind, Operand, Place, Rvalue, SourceLoc, Statement};
use instance::terminator::{Callee, SwitchCase, Terminator, TerminatorKind};
use rustc_hir::attrs::lang_items::LangItem;
use rustc_middle::mir::{self, AssertKind};
use rustc_middle::ty::{self, Instance, Ty};

use super::ProjectionError;
use super::abi::intern_instance_abi;
use super::coercion::{load_vtable_slot, split_wide_pointer};
use super::function::FnLowerer;
use super::layout::intern_layout;
use super::mir::{bind_temp, lower_operand, lower_place};
use super::terminator::{block_id, lower_unwind};

pub(super) struct DropSite<'tcx> {
    pub(super) loc: SourceLoc,
    pub(super) info: mir::SourceInfo,
    pub(super) place: mir::Place<'tcx>,
    pub(super) target: mir::BasicBlock,
    pub(super) unwind: mir::UnwindAction,
}

pub(super) struct AssertSite<'a, 'tcx> {
    pub(super) loc: SourceLoc,
    pub(super) info: mir::SourceInfo,
    pub(super) cond: &'a mir::Operand<'tcx>,
    pub(super) expected: bool,
    pub(super) msg: &'a mir::AssertMessage<'tcx>,
    pub(super) target: mir::BasicBlock,
    pub(super) unwind: mir::UnwindAction,
}

pub(super) fn lower_drop<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &DropSite<'tcx>,
    async_drop: Option<mir::BasicBlock>,
    out: &mut Vec<Statement>,
) -> Result<TerminatorKind, ProjectionError> {
    if async_drop.is_some() {
        return Err(ProjectionError::construct(
            "coroutine",
            "unexpanded async drop terminator",
        ));
    }
    let drop_ty = cx.place_ty(site.place);
    let drop_inst = Instance::resolve_drop_glue(cx.tables.tcx, drop_ty);
    if matches!(
        drop_inst.def,
        ty::InstanceKind::Shim(ty::ShimKind::DropGlue(_, None))
    ) {
        return Ok(TerminatorKind::Goto(block_id(site.target)));
    }
    if matches!(drop_ty.kind(), ty::Dynamic(..)) {
        return lower_dynamic_drop(cx, site, drop_ty, drop_inst, out);
    }
    lower_static_drop(cx, site, drop_ty, drop_inst, out)
}

fn lower_static_drop<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &DropSite<'tcx>,
    drop_ty: Ty<'tcx>,
    drop_inst: Instance<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<TerminatorKind, ProjectionError> {
    let lowered_place = lower_place(cx, site.place)?;
    let ptr_ty = Ty::new_mut_ptr(cx.tables.tcx, drop_ty);
    let ptr_place = bind_temp(cx, site.loc, ptr_ty, Rvalue::AddressOf(lowered_place), out)?;
    let mut args = vec![Operand::Move(ptr_place)];
    if drop_inst.def.requires_caller_location(cx.tables.tcx) {
        args.push(cx.caller_location_operand(site.info)?);
    }
    let abi = intern_instance_abi(cx.tables, drop_inst, ty::List::empty())?;
    let symbol = cx.tables.intern_function_symbol(drop_inst)?;
    let unit_local = cx.alloc_temp(cx.tables.tcx.types.unit)?;
    Ok(TerminatorKind::Call {
        callee: Callee::Direct { symbol, abi },
        args,
        destination: Place {
            local: unit_local,
            projection: Vec::new(),
        },
        target: Some(block_id(site.target)),
        unwind: lower_unwind(cx, site.unwind, site.info.span)?,
    })
}

fn lower_dynamic_drop<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &DropSite<'tcx>,
    drop_ty: Ty<'tcx>,
    drop_inst: Instance<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<TerminatorKind, ProjectionError> {
    let (thin_ptr, drop_fn) = extract_dyn_drop_target(cx, site, drop_ty, out)?;
    let call_bb = push_dyn_drop_call_block(cx, site, drop_inst, drop_fn.clone(), thin_ptr)?;
    let addr = cast_ptr_to_usize(cx, site.loc, drop_fn, out)?;
    Ok(TerminatorKind::Switch {
        value: Operand::Move(addr),
        cases: vec![SwitchCase {
            value: 0,
            target: block_id(site.target),
        }],
        otherwise: call_bb,
    })
}

fn extract_dyn_drop_target<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &DropSite<'tcx>,
    drop_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<(Operand, Operand), ProjectionError> {
    let lowered_place = lower_place(cx, site.place)?;
    let wide_ptr_ty = Ty::new_mut_ptr(cx.tables.tcx, drop_ty);
    let wide_ptr = bind_temp(
        cx,
        site.loc,
        wide_ptr_ty,
        Rvalue::AddressOf(lowered_place),
        out,
    )?;
    let (thin_ptr, vptr_opt) =
        split_wide_pointer(cx, site.loc, Operand::Move(wide_ptr), wide_ptr_ty, out)?;
    let vptr = vptr_opt.ok_or_else(|| ProjectionError::unknown("dyn drop missing vtable"))?;
    let drop_fn = load_vtable_slot(
        cx,
        site.loc,
        vptr,
        ty::COMMON_VTABLE_ENTRIES_DROPINPLACE,
        out,
    )?;
    Ok((thin_ptr, drop_fn))
}

fn push_dyn_drop_call_block<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &DropSite<'tcx>,
    drop_inst: Instance<'tcx>,
    drop_fn: Operand,
    thin_ptr: Operand,
) -> Result<BlockId, ProjectionError> {
    let virtual_drop = Instance {
        def: ty::InstanceKind::Virtual(drop_inst.def_id(), 0),
        args: drop_inst.args,
    };
    let abi = intern_instance_abi(cx.tables, virtual_drop, ty::List::empty())?;
    let unit_local = cx.alloc_temp(cx.tables.tcx.types.unit)?;
    let call_block = Block {
        statements: Vec::new(),
        terminator: Terminator {
            loc: site.loc,
            kind: TerminatorKind::Call {
                callee: Callee::Indirect {
                    pointer: drop_fn,
                    abi,
                },
                args: vec![thin_ptr],
                destination: Place {
                    local: unit_local,
                    projection: Vec::new(),
                },
                target: Some(block_id(site.target)),
                unwind: lower_unwind(cx, site.unwind, site.info.span)?,
            },
        },
        cleanup: false,
    };
    cx.push_extra_block(call_block)
}

fn cast_ptr_to_usize(
    cx: &mut FnLowerer<'_, '_>,
    loc: SourceLoc,
    ptr: Operand,
    out: &mut Vec<Statement>,
) -> Result<Place, ProjectionError> {
    let addr_ty = cx.tables.tcx.types.usize;
    let addr_layout = intern_layout(cx.tables, addr_ty)?;
    bind_temp(
        cx,
        loc,
        addr_ty,
        Rvalue::Cast {
            kind: CastKind::PtrToAddress,
            operand: ptr,
            layout: addr_layout,
        },
        out,
    )
}

pub(super) fn lower_assert<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &AssertSite<'_, 'tcx>,
) -> Result<TerminatorKind, ProjectionError> {
    if !cx.tables.tcx.sess.overflow_checks() && site.msg.is_optional_overflow_check() {
        return Ok(TerminatorKind::Goto(block_id(site.target)));
    }
    let tested = lower_operand(cx, site.cond)?;
    let fail_id = push_assert_fail_block(cx, site)?;
    let ok_id = block_id(site.target);
    let (zero_target, other_target) = if site.expected {
        (fail_id, ok_id)
    } else {
        (ok_id, fail_id)
    };
    Ok(TerminatorKind::Switch {
        value: tested,
        cases: vec![SwitchCase {
            value: 0,
            target: zero_target,
        }],
        otherwise: other_target,
    })
}

fn push_assert_fail_block<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    site: &AssertSite<'_, 'tcx>,
) -> Result<BlockId, ProjectionError> {
    let (lang_item, mut args) = assert_panic_callee(cx, site.msg)?;
    args.push(cx.caller_location_operand(site.info)?);
    let def_id = cx.tables.tcx.require_lang_item(lang_item, site.info.span);
    let panic_inst = Instance::mono(cx.tables.tcx, def_id);
    let abi = intern_instance_abi(cx.tables, panic_inst, ty::List::empty())?;
    let symbol = cx.tables.intern_function_symbol(panic_inst)?;
    let never_local = cx.alloc_temp(cx.tables.tcx.types.never)?;
    let fail_block = Block {
        statements: Vec::new(),
        terminator: Terminator {
            loc: site.loc,
            kind: TerminatorKind::Call {
                callee: Callee::Direct { symbol, abi },
                args,
                destination: Place {
                    local: never_local,
                    projection: Vec::new(),
                },
                target: None,
                unwind: lower_unwind(cx, site.unwind, site.info.span)?,
            },
        },
        cleanup: false,
    };
    cx.push_extra_block(fail_block)
}

fn assert_panic_callee<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    msg: &mir::AssertMessage<'tcx>,
) -> Result<(LangItem, Vec<Operand>), ProjectionError> {
    match msg {
        AssertKind::BoundsCheck { len, index } => Ok((
            LangItem::PanicBoundsCheck,
            vec![lower_operand(cx, index)?, lower_operand(cx, len)?],
        )),
        AssertKind::MisalignedPointerDereference { required, found } => Ok((
            LangItem::PanicMisalignedPointerDereference,
            vec![lower_operand(cx, required)?, lower_operand(cx, found)?],
        )),
        AssertKind::NullPointerDereference => {
            Ok((LangItem::PanicNullPointerDereference, Vec::new()))
        }
        AssertKind::NullReferenceConstructed => {
            Ok((LangItem::PanicNullReferenceConstructed, Vec::new()))
        }
        AssertKind::InvalidEnumConstruction(source) => Ok((
            LangItem::PanicInvalidEnumConstruction,
            vec![lower_operand(cx, source)?],
        )),
        other => Ok((other.panic_function(), Vec::new())),
    }
}
