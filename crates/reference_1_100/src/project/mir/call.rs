//! Call terminators: `rust-call` untupling, the `track_caller` location and
//! the choice between a known and a virtual callee.

use rustc_abi::ExternAbi;
use rustc_middle::mir::{
    Body as MirBody, Operand as MirOperand, SourceInfo, Terminator as MirTerminator,
    TerminatorKind as MirTerminatorKind, UnwindAction,
};
use rustc_middle::ty::{self, Ty};

use instance::layout::LayoutId;
use instance::mir::{
    BlockId, LocalId, Operand, Place, Projection as B5Projection, ProjectionKind, Rvalue,
    SourceLoc, Statement, StatementKind,
};
use instance::terminator::{Callee, Terminator, TerminatorKind};

use super::super::Projection;
use super::super::error::ProjectError;
use super::callee::Resolved;
use super::{BlockContext, block_id, push_local};

/// The pieces of one MIR call terminator.
struct CallParts<'a, 'tcx> {
    func: &'a MirOperand<'tcx>,
    args: &'a [rustc_span::Spanned<MirOperand<'tcx>>],
    info: SourceInfo,
}

/// The statements a terminator needs before it, built in order.
pub(super) struct Prefix<'a, 'b> {
    pub(super) context: &'a mut BlockContext<'b>,
    pub(super) statements: Vec<Statement>,
    pub(super) loc: SourceLoc,
}

impl Prefix<'_, '_> {
    /// A new local holding `value`.
    pub(super) fn temp(&mut self, layout: LayoutId, value: Rvalue) -> Result<Place, ProjectError> {
        let place = Place {
            local: LocalId(push_local(self.context.locals, layout)?),
            projection: Vec::new(),
        };
        self.statements.push(Statement {
            loc: self.loc,
            kind: StatementKind::Assign {
                place: place.clone(),
                value,
            },
        });
        Ok(place)
    }
}

impl<'tcx> Projection<'tcx> {
    pub(super) fn call_terminator(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        terminator: &MirTerminator<'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<(Vec<Statement>, Terminator), ProjectError> {
        let MirTerminatorKind::Call {
            func,
            args,
            destination,
            target,
            unwind,
            ..
        } = &terminator.kind
        else {
            return Err(ProjectError::Unsupported("non-call terminator"));
        };
        let parts = CallParts {
            func,
            args,
            info: terminator.source_info,
        };
        let mut prefix = Prefix {
            loc: self.source_loc(tables, parts.info.span)?,
            context,
            statements: Vec::new(),
        };
        let destination = self.place(tables, body, destination)?;
        let target = target.map(block_id).transpose()?;
        if let Some(kind) = self.caller_location_goto(
            tables,
            body,
            &parts,
            &mut prefix,
            (target, destination.clone()),
        )? {
            let loc = prefix.loc;
            return Ok((prefix.statements, Terminator { loc, kind }));
        }
        let kind = self.explicit_call_kind(
            tables,
            body,
            &parts,
            &mut prefix,
            (target, destination),
            *unwind,
        )?;
        let loc = prefix.loc;
        Ok((prefix.statements, Terminator { loc, kind }))
    }

    fn caller_location_goto(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        parts: &CallParts<'_, 'tcx>,
        prefix: &mut Prefix<'_, '_>,
        site: (Option<BlockId>, Place),
    ) -> Result<Option<TerminatorKind>, ProjectError> {
        let Some(target) = site.0 else {
            return Ok(None);
        };
        if !self.is_caller_location(body, parts.func) {
            return Ok(None);
        }
        let value = self.location_at(tables, body, (parts.info, prefix.context.caller))?;
        prefix.statements.push(Statement {
            loc: prefix.loc,
            kind: StatementKind::Assign {
                place: site.1,
                value: Rvalue::Use(value),
            },
        });
        Ok(Some(TerminatorKind::Goto(target)))
    }

    fn explicit_call_kind(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        parts: &CallParts<'_, 'tcx>,
        prefix: &mut Prefix<'_, '_>,
        site: (Option<BlockId>, Place),
        unwind: UnwindAction,
    ) -> Result<TerminatorKind, ProjectError> {
        let (target, destination) = site;
        Ok(match self.callee_and_args(tables, body, parts, prefix)? {
            Some((callee, args)) => TerminatorKind::Call {
                callee,
                args,
                destination,
                target,
                unwind: self.unwind_action(tables, unwind)?,
            },
            None => TerminatorKind::Goto(
                target.ok_or(ProjectError::Unsupported("noop drop glue without a target"))?,
            ),
        })
    }

    fn callee_and_args(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        parts: &CallParts<'_, 'tcx>,
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<Option<(Callee, Vec<Operand>)>, ProjectError> {
        let extra = self.variadic_types(body, parts);
        let resolved = self.callee(tables, body, (parts.func, extra))?;
        let (callee, mut args, tracked) = match resolved {
            Resolved::NoopDropGlue => return Ok(None),
            Resolved::Known { callee, tracked } => {
                let args = self.call_arguments(tables, body, parts, prefix)?;
                (callee, args, tracked)
            }
            Resolved::Virtual {
                instance,
                slot,
                tracked,
            } => {
                let mut args = self.call_arguments(tables, body, parts, prefix)?;
                let callee = self.virtual_callee(
                    tables,
                    body,
                    (parts, instance, slot),
                    (&mut args, prefix),
                )?;
                (callee, args, tracked)
            }
        };
        if tracked {
            args.push(self.location_at(tables, body, (parts.info, prefix.context.caller))?);
        }
        Ok(Some((callee, args)))
    }

    /// The vtable callee of a virtual call; its thin data pointer becomes the first argument.
    fn virtual_callee(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (parts, instance, slot): (&CallParts<'_, 'tcx>, ty::Instance<'tcx>, usize),
        (args, prefix): (&mut [Operand], &mut Prefix<'_, '_>),
    ) -> Result<Callee, ProjectError> {
        let receiver = parts
            .args
            .first()
            .ok_or(ProjectError::Unsupported("virtual call without receiver"))?;
        let receiver = self.receiver_pointer(tables, body, &receiver.node, prefix)?;
        let abi = self.virtual_abi(tables, instance)?;
        let (data, pointer) = self.vtable_slot(tables, receiver, slot, prefix)?;
        if let Some(first) = args.first_mut() {
            *first = Operand::Copy(data);
        }
        Ok(Callee::Indirect {
            pointer: Operand::Copy(pointer),
            abi,
        })
    }

    fn call_arguments(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        parts: &CallParts<'_, 'tcx>,
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<Vec<Operand>, ProjectError> {
        let func = parts.func.ty(&body.local_decls, self.tcx);
        let tupled = matches!(func.kind(), ty::FnDef(..) | ty::FnPtr(..))
            && func.fn_sig(self.tcx).abi() == ExternAbi::RustCall;
        let (spread, plain) = match parts.args.split_last() {
            Some((last, head)) if tupled => (Some(&last.node), head),
            _ => (None, parts.args),
        };
        let mut operands = Vec::with_capacity(parts.args.len());
        for arg in plain {
            operands.push(self.operand(tables, body, &arg.node)?);
        }
        if let Some(tuple) = spread {
            self.untuple(tables, body, (tuple, prefix), &mut operands)?;
        }
        Ok(operands)
    }

    /// The types of the arguments a C variadic callee takes beyond its signature.
    fn variadic_types(
        &self,
        body: &MirBody<'tcx>,
        parts: &CallParts<'_, 'tcx>,
    ) -> &'tcx ty::List<Ty<'tcx>> {
        let func = parts.func.ty(&body.local_decls, self.tcx);
        if !matches!(func.kind(), ty::FnDef(..) | ty::FnPtr(..)) {
            return ty::List::empty();
        }
        let sig = func.fn_sig(self.tcx);
        if !sig.c_variadic() {
            return ty::List::empty();
        }
        let fixed = sig.inputs().skip_binder().len();
        let extra = parts
            .args
            .iter()
            .skip(fixed)
            .map(|arg| arg.node.ty(&body.local_decls, self.tcx));
        self.tcx.mk_type_list_from_iter(extra)
    }

    /// Pushes one operand per field of the `rust-call` argument tuple.
    fn untuple(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (tuple, prefix): (&MirOperand<'tcx>, &mut Prefix<'_, '_>),
        operands: &mut Vec<Operand>,
    ) -> Result<(), ProjectError> {
        let ty = tuple.ty(&body.local_decls, self.tcx);
        let ty::Tuple(fields) = ty.kind() else {
            return Err(ProjectError::Unsupported("rust-call without a tuple"));
        };
        if fields.is_empty() {
            return Ok(());
        }
        let base = match self.operand(tables, body, tuple)? {
            Operand::Copy(place) | Operand::Move(place) => place,
            constant @ Operand::Constant(_) => {
                let layout = self.layout_id(&mut tables.layouts, ty)?;
                prefix.temp(layout, Rvalue::Use(constant))?
            }
        };
        for (index, field) in fields.iter().enumerate() {
            let index = u32::try_from(index)
                .map_err(|_| ProjectError::Unsupported("tuple above u32 fields"))?;
            let layout = self.layout_id(&mut tables.layouts, field)?;
            let mut place = base.clone();
            place.projection.push(B5Projection {
                kind: ProjectionKind::Field(index),
                layout,
            });
            operands.push(Operand::Move(place));
        }
        Ok(())
    }

    fn is_caller_location(&self, body: &MirBody<'tcx>, func: &MirOperand<'tcx>) -> bool {
        let ty = func.ty(&body.local_decls, self.tcx);
        let ty::FnDef(def, _) = ty.kind() else {
            return false;
        };
        self.tcx
            .intrinsic(*def)
            .is_some_and(|intrinsic| intrinsic.name.as_str() == "caller_location")
    }

    /// The `track_caller` location a call or panic at `info` passes on, given
    /// the location local of the enclosing body.
    pub(super) fn location_at(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (info, caller): (SourceInfo, Option<LocalId>),
    ) -> Result<Operand, ProjectError> {
        let own = caller.map(|local| {
            Ok(Operand::Copy(Place {
                local,
                projection: Vec::new(),
            }))
        });
        match body.caller_location_span(info, own, self.tcx, Err) {
            Ok(operand) => Ok(operand),
            Err(span) => {
                let value = rustc_middle::mir::Const::Val(
                    self.tcx.span_as_caller_location(span),
                    self.tcx.caller_location_ty(),
                );
                Ok(Operand::Constant(self.constant_id(tables, value)?))
            }
        }
    }
}
