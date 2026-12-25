//! Call terminator lowering (direct, indirect, virtual, intrinsic, `rust-call`, `track_caller`).

use instance::layout::LayoutId;
use instance::mir::{
    LocalId, Operand, Place, Projection, ProjectionKind, Rvalue, SourceLoc, Statement,
};
use instance::terminator::{Callee, TerminatorKind};
use rustc_abi::{BackendRepr, ExternAbi};
use rustc_middle::mir;
use rustc_middle::ty::consts::ConstExt;
use rustc_middle::ty::{self, GenericArgKind, Instance, InstanceKind, Ty};
use rustc_span::Spanned;

use super::ProjectionError;
use super::abi::{intern_fn_ptr_abi, intern_instance_abi};
use super::coercion::{load_vtable_slot, split_wide_pointer};
use super::function::FnLowerer;
use super::layout::{intern_layout, layout_of};
use super::mir::{bind_temp, lower_operand, lower_place};
use super::terminator::{block_id, lower_unwind};

pub(super) struct CallInput<'a, 'tcx> {
    pub(super) loc: SourceLoc,
    pub(super) info: mir::SourceInfo,
    pub(super) func: &'a mir::Operand<'tcx>,
    pub(super) args: &'a [Spanned<mir::Operand<'tcx>>],
    pub(super) destination: mir::Place<'tcx>,
    pub(super) target: Option<mir::BasicBlock>,
    pub(super) unwind: mir::UnwindAction,
}

/// Projects one MIR `TerminatorKind::Call` into a B5 [`TerminatorKind`].
pub(super) fn lower_call<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    input: &CallInput<'_, 'tcx>,
    out: &mut Vec<Statement>,
) -> Result<TerminatorKind, ProjectionError> {
    let func_ty = cx.operand_ty(input.func);
    let resolved = resolve_callee_instance(cx, func_ty, input.info.span)?;
    if let Some(inst) = resolved
        && let Some(special) = try_lower_special_instance(cx, inst, input, out)?
    {
        return Ok(special);
    }
    let fn_sig = func_ty.fn_sig(cx.tables.tcx);
    let extra_args = variadic_extra_args(cx, fn_sig, input.args);
    let mut call_args = prepare_call_arguments(cx, input, fn_sig.abi(), resolved, out)?;
    let callee = build_callee(cx, input, fn_sig, resolved, extra_args, &mut call_args, out)?;
    finish_call_terminator(cx, callee, call_args, input)
}

fn try_lower_special_instance<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
    input: &CallInput<'_, 'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Option<TerminatorKind>, ProjectionError> {
    match inst.def {
        InstanceKind::Shim(ty::ShimKind::DropGlue(_, None)) => {
            let next = input.target.map_or(TerminatorKind::Unreachable, |bb| {
                TerminatorKind::Goto(block_id(bb))
            });
            Ok(Some(next))
        }
        InstanceKind::Intrinsic(_) | InstanceKind::LlvmIntrinsic(_) => {
            lower_intrinsic_call(cx, inst, input, out).map(Some)
        }
        _ => Ok(None),
    }
}

fn prepare_call_arguments<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    input: &CallInput<'_, 'tcx>,
    abi: ExternAbi,
    resolved: Option<Instance<'tcx>>,
    out: &mut Vec<Statement>,
) -> Result<Vec<Operand>, ProjectionError> {
    let mut call_args = unpack_call_arguments(cx, input.loc, abi, input.args, out)?;
    if resolved.is_some_and(|inst| inst.def.requires_caller_location(cx.tables.tcx)) {
        call_args.push(cx.caller_location_operand(input.info)?);
    }
    Ok(call_args)
}

fn finish_call_terminator<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    callee: Callee,
    args: Vec<Operand>,
    input: &CallInput<'_, 'tcx>,
) -> Result<TerminatorKind, ProjectionError> {
    Ok(TerminatorKind::Call {
        callee,
        args,
        destination: lower_place(cx, input.destination)?,
        target: input.target.map(block_id),
        unwind: lower_unwind(cx, input.unwind, input.info.span)?,
    })
}

fn resolve_callee_instance<'tcx>(
    cx: &FnLowerer<'_, 'tcx>,
    func_ty: Ty<'tcx>,
    span: rustc_span::Span,
) -> Result<Option<Instance<'tcx>>, ProjectionError> {
    let ty::FnDef(def_id, fn_args) = *func_ty.kind() else {
        return Ok(None);
    };
    let clean_args = fn_args
        .no_bound_vars()
        .ok_or_else(|| ProjectionError::unknown("unsubstituted bound vars in FnDef"))?;
    let inst = Instance::try_resolve(cx.tables.tcx, cx.tables.typing_env, def_id, clean_args)
        .map_err(|err| {
            ProjectionError::unknown(format!("callee resolution error at {span:?}: {err:?}"))
        })?
        .ok_or_else(|| ProjectionError::unknown("unresolved monomorphic FnDef callee"))?;
    Ok(Some(inst))
}

fn lower_intrinsic_call<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
    input: &CallInput<'_, 'tcx>,
    out: &mut Vec<Statement>,
) -> Result<TerminatorKind, ProjectionError> {
    let name = intrinsic_callee_name(cx, inst);
    let (type_args, const_args) = intrinsic_generic_args(cx, inst)?;
    let abi = cx.operand_ty(input.func).fn_sig(cx.tables.tcx).abi();
    let call_args = prepare_call_arguments(cx, input, abi, Some(inst), out)?;
    let callee = Callee::Intrinsic {
        name,
        type_args,
        const_args,
    };
    finish_call_terminator(cx, callee, call_args, input)
}

fn intrinsic_callee_name<'tcx>(cx: &FnLowerer<'_, 'tcx>, inst: Instance<'tcx>) -> String {
    match inst.def {
        InstanceKind::Intrinsic(def_id) => cx.tables.tcx.item_name(def_id).as_str().to_owned(),
        InstanceKind::LlvmIntrinsic(_) => cx.tables.tcx.symbol_name(inst).name.to_owned(),
        _ => String::new(),
    }
}

fn intrinsic_generic_args<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
) -> Result<(Vec<LayoutId>, Vec<u128>), ProjectionError> {
    let mut type_args = Vec::new();
    let mut const_args = Vec::new();
    for arg in inst.args {
        push_intrinsic_generic_arg(cx, arg, &mut type_args, &mut const_args)?;
    }
    Ok((type_args, const_args))
}

fn push_intrinsic_generic_arg<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    arg: ty::GenericArg<'tcx>,
    type_args: &mut Vec<LayoutId>,
    const_args: &mut Vec<u128>,
) -> Result<(), ProjectionError> {
    match arg.kind() {
        GenericArgKind::Type(ty) => {
            type_args.push(intern_layout(cx.tables, cx.mono_ty(ty))?);
        }
        GenericArgKind::Const(ct) => {
            let mono = cx.tables.monomorphize(cx.instance, ct);
            let scalar = mono
                .try_to_leaf()
                .ok_or_else(|| ProjectionError::unknown("non-scalar intrinsic const generic"))?;
            const_args.push(scalar.to_bits(scalar.size()));
        }
        GenericArgKind::Lifetime(_) => {}
    }
    Ok(())
}

fn variadic_extra_args<'tcx>(
    cx: &FnLowerer<'_, 'tcx>,
    fn_sig: ty::PolyFnSig<'tcx>,
    args: &[Spanned<mir::Operand<'tcx>>],
) -> &'tcx ty::List<Ty<'tcx>> {
    let fixed_len = fn_sig.inputs().skip_binder().len();
    let tail = args.get(fixed_len..).unwrap_or_default();
    cx.tables
        .tcx
        .mk_type_list_from_iter(tail.iter().map(|arg| cx.operand_ty(&arg.node)))
}

fn unpack_call_arguments<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    abi: ExternAbi,
    args: &[Spanned<mir::Operand<'tcx>>],
    out: &mut Vec<Statement>,
) -> Result<Vec<Operand>, ProjectionError> {
    if abi != ExternAbi::RustCall {
        return lower_plain_call_args(cx, args);
    }
    unpack_rust_call_args(cx, loc, args, out)
}

fn lower_plain_call_args<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    args: &[Spanned<mir::Operand<'tcx>>],
) -> Result<Vec<Operand>, ProjectionError> {
    let mut lowered = Vec::with_capacity(args.len());
    for arg in args {
        lowered.push(lower_operand(cx, &arg.node)?);
    }
    Ok(lowered)
}

fn unpack_rust_call_args<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    args: &[Spanned<mir::Operand<'tcx>>],
    out: &mut Vec<Statement>,
) -> Result<Vec<Operand>, ProjectionError> {
    let (prefix, pack) = split_rust_call_inputs(cx, args)?;
    let pack_ty = cx.operand_ty(pack);
    let ty::Tuple(elements) = *pack_ty.kind() else {
        return Err(ProjectionError::unknown(
            "rust-call packed argument is not a tuple",
        ));
    };
    let lowered_pack = lower_operand(cx, pack)?;
    let pack_place = bind_temp(cx, loc, pack_ty, Rvalue::Use(lowered_pack), out)?;
    project_tuple_fields(cx, pack_place.local, prefix, elements)
}

fn split_rust_call_inputs<'a, 'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    args: &'a [Spanned<mir::Operand<'tcx>>],
) -> Result<(Option<Operand>, &'a mir::Operand<'tcx>), ProjectionError> {
    match args {
        [pack] => Ok((None, &pack.node)),
        [first, pack] => Ok((Some(lower_operand(cx, &first.node)?), &pack.node)),
        _ => Err(ProjectionError::unknown(
            "rust-call expects 1 or 2 MIR arguments",
        )),
    }
}

fn project_tuple_fields<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    tuple_local: LocalId,
    prefix: Option<Operand>,
    elements: &'tcx ty::List<Ty<'tcx>>,
) -> Result<Vec<Operand>, ProjectionError> {
    let mut unpacked = Vec::with_capacity(1 + elements.len());
    unpacked.extend(prefix);
    for (idx, elem_ty) in elements.iter().enumerate() {
        let elem_layout = intern_layout(cx.tables, elem_ty)?;
        unpacked.push(Operand::Move(Place {
            local: tuple_local,
            projection: vec![Projection {
                kind: ProjectionKind::Field(u32::try_from(idx).unwrap_or(0)),
                layout: elem_layout,
            }],
        }));
    }
    Ok(unpacked)
}

fn build_callee<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    input: &CallInput<'_, 'tcx>,
    fn_sig: ty::PolyFnSig<'tcx>,
    resolved: Option<Instance<'tcx>>,
    extra_args: &'tcx ty::List<Ty<'tcx>>,
    call_args: &mut [Operand],
    out: &mut Vec<Statement>,
) -> Result<Callee, ProjectionError> {
    match resolved {
        Some(
            inst @ Instance {
                def: InstanceKind::Virtual(_, vtable_idx),
                ..
            },
        ) => build_virtual_callee(cx, input, inst, vtable_idx, extra_args, call_args, out),
        Some(inst) => build_direct_callee(cx, inst, extra_args),
        None => build_fn_ptr_callee(cx, input.func, fn_sig, extra_args),
    }
}

fn build_direct_callee<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
    extra_args: &'tcx ty::List<Ty<'tcx>>,
) -> Result<Callee, ProjectionError> {
    let abi = intern_instance_abi(cx.tables, inst, extra_args)?;
    let symbol = cx.tables.intern_function_symbol(inst)?;
    Ok(Callee::Direct { symbol, abi })
}

fn build_fn_ptr_callee<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    func: &mir::Operand<'tcx>,
    fn_sig: ty::PolyFnSig<'tcx>,
    extra_args: &'tcx ty::List<Ty<'tcx>>,
) -> Result<Callee, ProjectionError> {
    let abi = intern_fn_ptr_abi(cx.tables, fn_sig, extra_args)?;
    let pointer = lower_operand(cx, func)?;
    Ok(Callee::Indirect { pointer, abi })
}

fn build_virtual_callee<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    input: &CallInput<'_, 'tcx>,
    inst: Instance<'tcx>,
    vtable_idx: usize,
    extra_args: &'tcx ty::List<Ty<'tcx>>,
    call_args: &mut [Operand],
    out: &mut Vec<Statement>,
) -> Result<Callee, ProjectionError> {
    let abi = intern_instance_abi(cx.tables, inst, extra_args)?;
    let first_mir_arg = input
        .args
        .first()
        .ok_or_else(|| ProjectionError::unknown("virtual call without receiver"))?;
    let mono_recv = cx.operand_ty(&first_mir_arg.node);
    let first_arg = call_args
        .first_mut()
        .ok_or_else(|| ProjectionError::unknown("virtual call without argument"))?;
    let placeholder = Operand::Copy(Place {
        local: LocalId(0),
        projection: Vec::new(),
    });
    let orig = std::mem::replace(first_arg, placeholder);
    let (thin_self, method_ptr) =
        extract_virtual_target(cx, input.loc, orig, mono_recv, vtable_idx, out)?;
    *first_arg = thin_self;
    Ok(Callee::Indirect {
        pointer: method_ptr,
        abi,
    })
}

fn extract_virtual_target<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    receiver: Operand,
    recv_ty: Ty<'tcx>,
    vtable_idx: usize,
    out: &mut Vec<Statement>,
) -> Result<(Operand, Operand), ProjectionError> {
    let (ptr_op, ptr_ty) = peel_receiver_to_pointer(cx, loc, receiver, recv_ty, out)?;
    let ptr_layout = layout_of(cx.tables, ptr_ty)?;
    if !matches!(ptr_layout.backend_repr, BackendRepr::ScalarPair { .. }) {
        return Err(ProjectionError::unknown(
            "virtual receiver pointer is not a wide pointer",
        ));
    }
    let (thin, vptr_opt) = split_wide_pointer(cx, loc, ptr_op, ptr_ty, out)?;
    let vptr = vptr_opt.ok_or_else(|| ProjectionError::unknown("virtual call missing vtable"))?;
    let method_ptr = load_vtable_slot(cx, loc, vptr, vtable_idx, out)?;
    Ok((thin, method_ptr))
}

fn peel_receiver_to_pointer<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    mut current: Operand,
    mut recv_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<(Operand, Ty<'tcx>), ProjectionError> {
    while !recv_ty.is_raw_ptr() && !recv_ty.is_ref() {
        (current, recv_ty) = peel_one_receiver_wrapper(cx, loc, current, recv_ty, out)?;
    }
    Ok((current, recv_ty))
}

fn peel_one_receiver_wrapper<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    current: Operand,
    recv_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<(Operand, Ty<'tcx>), ProjectionError> {
    let layout = layout_of(cx.tables, recv_ty)?;
    let Some((idx, inner)) = layout.non_1zst_field(&cx.tables.layout_cx) else {
        return Err(ProjectionError::unknown(
            "DispatchFromDyn receiver lacks unique non-1ZST field",
        ));
    };
    let holder = bind_temp(cx, loc, recv_ty, Rvalue::Use(current), out)?;
    let field_layout = intern_layout(cx.tables, inner.ty)?;
    let next = Operand::Move(Place {
        local: holder.local,
        projection: vec![Projection {
            kind: ProjectionKind::Field(idx.as_u32()),
            layout: field_layout,
        }],
    });
    Ok((next, inner.ty))
}
