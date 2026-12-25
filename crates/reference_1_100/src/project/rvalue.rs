//! MIR rvalue projection into B5 [`Rvalue`] nodes.

use instance::mir::{BinaryOp, CastKind, Operand, Rvalue, SourceLoc, Statement, UnaryOp};
use rustc_abi::FieldIdx;
use rustc_middle::mir::{self, AggregateKind, BinOp, UnOp};
use rustc_middle::ty::Ty;
use rustc_middle::ty::consts::ConstExt;

use super::ProjectionError;
use super::coercion::lower_cast;
use super::function::FnLowerer;
use super::layout::intern_layout;
use super::mir::{lower_operand, lower_place};

/// Projects one MIR [`mir::Rvalue`] into a B5 [`Rvalue`].
pub(super) fn lower_rvalue<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    dest_ty: Ty<'tcx>,
    rvalue: &mir::Rvalue<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    if let Some(value) = try_lower_place_rvalue(cx, rvalue)? {
        return Ok(value);
    }
    lower_computed_rvalue(cx, loc, dest_ty, rvalue, out)
}

fn try_lower_place_rvalue<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    rvalue: &mir::Rvalue<'tcx>,
) -> Result<Option<Rvalue>, ProjectionError> {
    match rvalue {
        mir::Rvalue::Use(op, _) | mir::Rvalue::WrapUnsafeBinder(op, _) => {
            lower_operand(cx, op).map(|val| Some(Rvalue::Use(val)))
        }
        mir::Rvalue::CopyForDeref(place) => {
            lower_place(cx, *place).map(|pl| Some(Rvalue::Use(Operand::Copy(pl))))
        }
        mir::Rvalue::Ref(_, _, place) | mir::Rvalue::RawPtr(_, place) => {
            lower_place(cx, *place).map(|pl| Some(Rvalue::AddressOf(pl)))
        }
        mir::Rvalue::Discriminant(place) => {
            lower_place(cx, *place).map(|pl| Some(Rvalue::Discriminant(pl)))
        }
        _ => Ok(None),
    }
}

fn lower_computed_rvalue<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    dest_ty: Ty<'tcx>,
    rvalue: &mir::Rvalue<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    match rvalue {
        mir::Rvalue::Repeat(op, len) => lower_repeat(cx, op, *len),
        mir::Rvalue::ThreadLocalRef(def_id) => cx
            .tables
            .intern_static_symbol(*def_id)
            .map(Rvalue::ThreadLocalAddress),
        mir::Rvalue::Cast(kind, op, to_ty) => {
            let mono_to = cx.mono_ty(*to_ty);
            lower_cast(cx, loc, *kind, op, mono_to, out)
        }
        mir::Rvalue::BinaryOp(op, pair) => lower_binary(cx, *op, &pair.0, &pair.1),
        mir::Rvalue::UnaryOp(op, operand) => lower_unary(cx, *op, operand),
        mir::Rvalue::Aggregate(kind, operands) => lower_aggregate(cx, dest_ty, kind, &operands.raw),
        mir::Rvalue::Reborrow(..) => Err(ProjectionError::unknown(
            "ADT Reborrow rvalue is not supported in B5",
        )),
        other => Err(ProjectionError::unknown(format!(
            "unexpected rvalue in computed dispatch {other:?}"
        ))),
    }
}

fn lower_repeat<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    op: &mir::Operand<'tcx>,
    len: rustc_middle::ty::Const<'tcx>,
) -> Result<Rvalue, ProjectionError> {
    let mono_len = cx.tables.monomorphize(cx.instance, len);
    let count = mono_len
        .try_to_target_usize(cx.tables.tcx)
        .ok_or_else(|| ProjectionError::unknown("unevaluated Repeat length"))?;
    Ok(Rvalue::Repeat {
        value: lower_operand(cx, op)?,
        count,
    })
}

fn lower_binary<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    op: BinOp,
    left: &mir::Operand<'tcx>,
    right: &mir::Operand<'tcx>,
) -> Result<Rvalue, ProjectionError> {
    Ok(Rvalue::Binary {
        op: lower_binop(op),
        left: lower_operand(cx, left)?,
        right: lower_operand(cx, right)?,
    })
}

fn lower_unary<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    op: UnOp,
    operand: &mir::Operand<'tcx>,
) -> Result<Rvalue, ProjectionError> {
    let lowered = match op {
        UnOp::Not => UnaryOp::Not,
        UnOp::Neg => UnaryOp::Neg,
        UnOp::PtrMetadata => UnaryOp::PtrMetadata,
    };
    Ok(Rvalue::Unary {
        op: lowered,
        operand: lower_operand(cx, operand)?,
    })
}

fn lower_aggregate<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    dest_ty: Ty<'tcx>,
    kind: &AggregateKind<'tcx>,
    operands: &[mir::Operand<'tcx>],
) -> Result<Rvalue, ProjectionError> {
    if let AggregateKind::RawPtr(pointee_ty, _) = *kind {
        return lower_raw_ptr_aggregate(cx, dest_ty, pointee_ty, operands);
    }
    let (variant, union_field) = match *kind {
        AggregateKind::Adt(_, var_idx, _, _, active_union) => {
            (var_idx.as_u32(), active_union.map(FieldIdx::as_u32))
        }
        _ => (0, None),
    };
    let mut fields = Vec::with_capacity(operands.len());
    for operand in operands {
        fields.push(lower_operand(cx, operand)?);
    }
    Ok(Rvalue::Aggregate {
        variant,
        union_field,
        fields,
    })
}

fn lower_raw_ptr_aggregate<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    dest_ty: Ty<'tcx>,
    pointee_ty: Ty<'tcx>,
    operands: &[mir::Operand<'tcx>],
) -> Result<Rvalue, ProjectionError> {
    let mono_pointee = cx.mono_ty(pointee_ty);
    let [data, meta] = operands else {
        return Err(ProjectionError::unknown(
            "RawPtr aggregate expects 2 operands",
        ));
    };
    if !cx
        .tables
        .tcx
        .type_has_metadata(mono_pointee, cx.tables.typing_env)
    {
        let layout = intern_layout(cx.tables, dest_ty)?;
        return Ok(Rvalue::Cast {
            kind: CastKind::PtrToPtr,
            operand: lower_operand(cx, data)?,
            layout,
        });
    }
    Ok(Rvalue::Aggregate {
        variant: 0,
        union_field: None,
        fields: vec![lower_operand(cx, data)?, lower_operand(cx, meta)?],
    })
}

fn lower_binop(op: BinOp) -> BinaryOp {
    lower_arith_binop(op)
        .or_else(|| lower_bit_shift_binop(op))
        .unwrap_or_else(|| lower_cmp_offset_binop(op))
}

fn lower_arith_binop(op: BinOp) -> Option<BinaryOp> {
    match op {
        BinOp::Add => Some(BinaryOp::Add),
        BinOp::AddUnchecked => Some(BinaryOp::AddUnchecked),
        BinOp::AddWithOverflow => Some(BinaryOp::AddWithOverflow),
        BinOp::Sub => Some(BinaryOp::Sub),
        BinOp::SubUnchecked => Some(BinaryOp::SubUnchecked),
        BinOp::SubWithOverflow => Some(BinaryOp::SubWithOverflow),
        BinOp::Mul => Some(BinaryOp::Mul),
        BinOp::MulUnchecked => Some(BinaryOp::MulUnchecked),
        _ => lower_mul_div_binop(op),
    }
}

fn lower_mul_div_binop(op: BinOp) -> Option<BinaryOp> {
    match op {
        BinOp::MulWithOverflow => Some(BinaryOp::MulWithOverflow),
        BinOp::Div => Some(BinaryOp::Div),
        BinOp::Rem => Some(BinaryOp::Rem),
        _ => None,
    }
}

fn lower_bit_shift_binop(op: BinOp) -> Option<BinaryOp> {
    match op {
        BinOp::BitXor => Some(BinaryOp::BitXor),
        BinOp::BitAnd => Some(BinaryOp::BitAnd),
        BinOp::BitOr => Some(BinaryOp::BitOr),
        BinOp::Shl => Some(BinaryOp::Shl),
        BinOp::ShlUnchecked => Some(BinaryOp::ShlUnchecked),
        BinOp::Shr => Some(BinaryOp::Shr),
        BinOp::ShrUnchecked => Some(BinaryOp::ShrUnchecked),
        _ => None,
    }
}

fn lower_cmp_offset_binop(op: BinOp) -> BinaryOp {
    match op {
        BinOp::Eq => BinaryOp::Eq,
        BinOp::Lt => BinaryOp::Lt,
        BinOp::Le => BinaryOp::Le,
        BinOp::Ne => BinaryOp::Ne,
        BinOp::Ge => BinaryOp::Ge,
        BinOp::Gt => BinaryOp::Gt,
        BinOp::Cmp => BinaryOp::Cmp,
        _ => BinaryOp::Offset,
    }
}
