//! MIR rvalue and operand conversion to B5 values.

use rustc_middle::mir::{
    AggregateKind, BinOp, Body as MirBody, CastKind, Operand as MirOperand, Rvalue as MirRvalue,
    UnOp,
};
use rustc_middle::ty::consts::ConstExt;
use rustc_middle::ty::{self, Ty, TyCtxt, TypingEnv};

use instance::body::SymbolKind;
use instance::mir::{BinaryOp, Operand, Rvalue, UnaryOp};

use super::super::Projection;
use super::super::error::ProjectError;
use super::coercion::Coercion;

fn binop_add(op: BinOp) -> Option<BinaryOp> {
    Some(match op {
        BinOp::Add => BinaryOp::Add,
        BinOp::AddUnchecked => BinaryOp::AddUnchecked,
        BinOp::AddWithOverflow => BinaryOp::AddWithOverflow,
        _ => return None,
    })
}

fn binop_mul(op: BinOp) -> Option<BinaryOp> {
    Some(match op {
        BinOp::Sub => BinaryOp::Sub,
        BinOp::SubUnchecked => BinaryOp::SubUnchecked,
        BinOp::SubWithOverflow => BinaryOp::SubWithOverflow,
        BinOp::Mul => BinaryOp::Mul,
        BinOp::MulUnchecked => BinaryOp::MulUnchecked,
        BinOp::MulWithOverflow => BinaryOp::MulWithOverflow,
        _ => return None,
    })
}

fn binop_misc(op: BinOp) -> Option<BinaryOp> {
    Some(match op {
        BinOp::Div => BinaryOp::Div,
        BinOp::Rem => BinaryOp::Rem,
        _ => return None,
    })
}

fn binop_bits(op: BinOp) -> Option<BinaryOp> {
    Some(match op {
        BinOp::BitXor => BinaryOp::BitXor,
        BinOp::BitAnd => BinaryOp::BitAnd,
        BinOp::BitOr => BinaryOp::BitOr,
        BinOp::Shl => BinaryOp::Shl,
        BinOp::ShlUnchecked => BinaryOp::ShlUnchecked,
        BinOp::Shr => BinaryOp::Shr,
        BinOp::ShrUnchecked => BinaryOp::ShrUnchecked,
        _ => return None,
    })
}

fn binop_compare(op: BinOp) -> Option<BinaryOp> {
    Some(match op {
        BinOp::Eq => BinaryOp::Eq,
        BinOp::Lt => BinaryOp::Lt,
        BinOp::Le => BinaryOp::Le,
        BinOp::Ne => BinaryOp::Ne,
        BinOp::Ge => BinaryOp::Ge,
        BinOp::Gt => BinaryOp::Gt,
        BinOp::Cmp => BinaryOp::Cmp,
        _ => return None,
    })
}

fn binop_offset(op: BinOp) -> Option<BinaryOp> {
    match op {
        BinOp::Offset => Some(BinaryOp::Offset),
        _ => None,
    }
}

fn binop(op: BinOp) -> Result<BinaryOp, ProjectError> {
    binop_add(op)
        .or_else(|| binop_mul(op))
        .or_else(|| binop_misc(op))
        .or_else(|| binop_bits(op))
        .or_else(|| binop_compare(op))
        .or_else(|| binop_offset(op))
        .ok_or(ProjectError::Unsupported("binary operator"))
}

fn unop(op: UnOp) -> UnaryOp {
    match op {
        UnOp::Not => UnaryOp::Not,
        UnOp::Neg => UnaryOp::Neg,
        UnOp::PtrMetadata => UnaryOp::PtrMetadata,
    }
}

fn cast_numeric(kind: CastKind) -> Option<instance::mir::CastKind> {
    Some(match kind {
        CastKind::IntToInt => instance::mir::CastKind::IntToInt,
        CastKind::IntToFloat => instance::mir::CastKind::IntToFloat,
        CastKind::FloatToInt => instance::mir::CastKind::FloatToInt,
        CastKind::FloatToFloat => instance::mir::CastKind::FloatToFloat,
        _ => return None,
    })
}

fn cast_pointer(kind: CastKind) -> Option<instance::mir::CastKind> {
    Some(match kind {
        CastKind::PtrToPtr | CastKind::PointerCoercion(_, _) => instance::mir::CastKind::PtrToPtr,
        CastKind::FnPtrToPtr => instance::mir::CastKind::FnPtrToPtr,
        CastKind::PointerExposeProvenance => instance::mir::CastKind::PtrToAddress,
        CastKind::PointerWithExposedProvenance => instance::mir::CastKind::AddressToPtr,
        _ => return None,
    })
}

fn cast_reinterpret(kind: CastKind) -> Option<instance::mir::CastKind> {
    match kind {
        CastKind::Transmute | CastKind::BoxDerefTransmute => {
            Some(instance::mir::CastKind::Transmute)
        }
        _ => None,
    }
}

fn cast_kind(kind: CastKind) -> Option<instance::mir::CastKind> {
    cast_numeric(kind)
        .or_else(|| cast_pointer(kind))
        .or_else(|| cast_reinterpret(kind))
}

fn aggregate_parts(kind: &AggregateKind<'_>) -> Result<(u32, Option<u32>), ProjectError> {
    match kind {
        AggregateKind::Adt(_, variant, _, _, field) => Ok((
            super::place::variant_u32(*variant),
            match field {
                Some(field) => Some(super::place::field_u32(*field)?),
                None => None,
            },
        )),
        AggregateKind::Array(_)
        | AggregateKind::Tuple
        | AggregateKind::Closure(_, _)
        | AggregateKind::Coroutine(_, _)
        | AggregateKind::CoroutineClosure(_, _) => Ok((0, None)),
        AggregateKind::RawPtr(_, _) => Err(ProjectError::Unsupported("raw pointer aggregate")),
    }
}

pub(super) fn const_bits<'tcx>(
    tcx: TyCtxt<'tcx>,
    value: ty::Const<'tcx>,
) -> Result<u128, ProjectError> {
    let value = value
        .try_to_value()
        .ok_or(ProjectError::Unsupported("const value"))?;
    value
        .try_to_bits(tcx, TypingEnv::fully_monomorphized())
        .ok_or(ProjectError::Unsupported("const value"))
}

fn const_count<'tcx>(tcx: TyCtxt<'tcx>, value: ty::Const<'tcx>) -> Result<u64, ProjectError> {
    let bits = const_bits(tcx, value)?;
    u64::try_from(bits).map_err(|_| ProjectError::Unsupported("array length above u64"))
}

impl<'tcx> Projection<'tcx> {
    fn repeat_rvalue(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        parts: (&MirOperand<'tcx>, ty::Const<'tcx>),
    ) -> Result<Rvalue, ProjectError> {
        let (operand, count) = parts;
        Ok(Rvalue::Repeat {
            value: self.operand(tables, body, operand)?,
            count: const_count(self.tcx, count)?,
        })
    }

    fn cast_rvalue(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (operand, ty, kind): (&MirOperand<'tcx>, &Ty<'tcx>, CastKind),
    ) -> Result<Rvalue, ProjectError> {
        if let CastKind::PointerCoercion(coercion, _) = kind
            && let Some(rvalue) = self.coercion_rvalue(
                tables,
                body,
                coercion,
                Coercion {
                    operand,
                    source: operand.ty(body, self.tcx),
                    target: *ty,
                },
            )?
        {
            return Ok(rvalue);
        }
        let Some(kind) = cast_kind(kind) else {
            return Ok(Rvalue::Use(self.operand(tables, body, operand)?));
        };
        Ok(Rvalue::Cast {
            kind,
            operand: self.operand(tables, body, operand)?,
            layout: self.layout_id(&mut tables.layouts, *ty)?,
        })
    }

    fn rvalue_simple(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        rvalue: &MirRvalue<'tcx>,
    ) -> Option<Result<Rvalue, ProjectError>> {
        Some(match rvalue {
            MirRvalue::Use(operand, _) => self.operand(tables, body, operand).map(Rvalue::Use),
            MirRvalue::Ref(_, _, place)
            | MirRvalue::RawPtr(_, place)
            | MirRvalue::Reborrow(_, _, place) => {
                self.place(tables, body, place).map(Rvalue::AddressOf)
            }
            MirRvalue::ThreadLocalRef(did) => Ok(Rvalue::ThreadLocalAddress(self.symbol_for_def(
                tables,
                *did,
                SymbolKind::ThreadLocal,
            ))),
            MirRvalue::CopyForDeref(place) => self
                .place(tables, body, place)
                .map(|place| Rvalue::Use(Operand::Copy(place))),
            MirRvalue::WrapUnsafeBinder(operand, _) => {
                self.operand(tables, body, operand).map(Rvalue::Use)
            }
            _ => return None,
        })
    }

    fn rvalue_operator(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        rvalue: &MirRvalue<'tcx>,
    ) -> Option<Result<Rvalue, ProjectError>> {
        Some(match rvalue {
            MirRvalue::Repeat(operand, count) => {
                self.repeat_rvalue(tables, body, (operand, *count))
            }
            MirRvalue::Cast(kind, operand, ty) => {
                self.cast_rvalue(tables, body, (operand, ty, *kind))
            }
            MirRvalue::BinaryOp(op, pair) => self.operand(tables, body, &pair.0).and_then(|left| {
                Ok(Rvalue::Binary {
                    op: binop(*op)?,
                    left,
                    right: self.operand(tables, body, &pair.1)?,
                })
            }),
            MirRvalue::UnaryOp(op, operand) => {
                self.operand(tables, body, operand)
                    .map(|operand| Rvalue::Unary {
                        op: unop(*op),
                        operand,
                    })
            }
            MirRvalue::Discriminant(place) => {
                self.place(tables, body, place).map(Rvalue::Discriminant)
            }
            MirRvalue::Aggregate(kind, fields) => {
                self.aggregate_rvalue(tables, body, kind, fields.raw.as_slice())
            }
            _ => return None,
        })
    }

    fn aggregate_rvalue(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        kind: &AggregateKind<'tcx>,
        fields: &[MirOperand<'tcx>],
    ) -> Result<Rvalue, ProjectError> {
        if matches!(
            kind,
            AggregateKind::Coroutine(_, _) | AggregateKind::CoroutineClosure(_, _)
        ) {
            return Err(ProjectError::Unsupported("coroutine"));
        }
        if let AggregateKind::RawPtr(_, _) = kind {
            return self.raw_pointer_rvalue(tables, body, fields);
        }
        let (variant, union_field) = aggregate_parts(kind)?;
        let values = fields
            .iter()
            .map(|field| self.operand(tables, body, field))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Rvalue::Aggregate {
            variant,
            union_field,
            fields: values,
        })
    }

    fn raw_pointer_rvalue(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        fields: &[MirOperand<'tcx>],
    ) -> Result<Rvalue, ProjectError> {
        let [data, metadata] = fields else {
            return Err(ProjectError::Unsupported("raw pointer aggregate"));
        };
        Ok(Rvalue::WidePointer {
            data: self.operand(tables, body, data)?,
            metadata: self.operand(tables, body, metadata)?,
        })
    }

    pub(super) fn rvalue(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        rvalue: &MirRvalue<'tcx>,
    ) -> Result<Rvalue, ProjectError> {
        if let Some(result) = self.rvalue_simple(tables, body, rvalue) {
            return result;
        }
        self.rvalue_operator(tables, body, rvalue)
            .unwrap_or(Err(ProjectError::Unsupported("MIR rvalue")))
    }
}
