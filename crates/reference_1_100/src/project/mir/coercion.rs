//! Pointer coercions that change the value: function pointers and unsizing.

use std::collections::BTreeMap;

use rustc_hir::def_id::DefId;
use rustc_middle::mir::{Body as MirBody, Operand as MirOperand};
use rustc_middle::ty::adjustment::PointerCoercion;
use rustc_middle::ty::consts::ConstExt;
use rustc_middle::ty::{self, Ty, TypingEnv};

use instance::body::SymbolKind;
use instance::constant::{ConstScalar, ConstValue, Constant, RelocTarget};
use instance::mir::{Operand, Rvalue};

use super::super::Projection;
use super::super::error::ProjectError;
use super::super::layout::pointee_ty;

/// The casted pointer value and its source and target types.
#[derive(Clone, Copy)]
pub(super) struct Coercion<'a, 'tcx> {
    pub(super) operand: &'a MirOperand<'tcx>,
    pub(super) source: Ty<'tcx>,
    pub(super) target: Ty<'tcx>,
}

impl<'tcx> Projection<'tcx> {
    /// The rvalue of a coercion that is not a plain pointer cast, or `None`.
    pub(super) fn coercion_rvalue(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        kind: PointerCoercion,
        coercion: Coercion<'_, 'tcx>,
    ) -> Result<Option<Rvalue>, ProjectError> {
        match kind {
            PointerCoercion::ReifyFnPointer(_) => self.reify(tables, coercion).map(Some),
            PointerCoercion::ClosureFnPointer(_) => {
                self.closure_pointer(tables, coercion).map(Some)
            }
            PointerCoercion::Unsize => self.unsize(tables, body, coercion).map(Some),
            PointerCoercion::UnsafeFnPointer
            | PointerCoercion::MutToConstPointer
            | PointerCoercion::ArrayToPointer => Ok(None),
        }
    }

    fn reify(
        &mut self,
        tables: &mut super::super::Tables,
        coercion: Coercion<'_, 'tcx>,
    ) -> Result<Rvalue, ProjectError> {
        let ty::FnDef(def, binder) = *coercion.source.kind() else {
            return Err(ProjectError::Unsupported("reified non-function"));
        };
        let args = binder
            .no_bound_vars()
            .ok_or(ProjectError::Unsupported("higher-ranked fn pointer"))?;
        let instance = self.fn_pointer_instance(def, args)?;
        self.function_address(tables, instance, coercion.target)
    }

    fn fn_pointer_instance(
        &self,
        def: DefId,
        args: ty::GenericArgsRef<'tcx>,
    ) -> Result<ty::Instance<'tcx>, ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        ty::Instance::resolve_for_fn_ptr(self.tcx, typing_env, def, args)
            .ok_or_else(|| ProjectError::Reference("unresolved function pointer".to_owned()))
    }

    fn closure_pointer(
        &mut self,
        tables: &mut super::super::Tables,
        coercion: Coercion<'_, 'tcx>,
    ) -> Result<Rvalue, ProjectError> {
        let ty::Closure(def, args) = *coercion.source.kind() else {
            return Err(ProjectError::Unsupported("fn pointer of a non-closure"));
        };
        let instance = ty::Instance::resolve_closure(self.tcx, def, args, ty::ClosureKind::FnOnce);
        self.function_address(tables, instance, coercion.target)
    }

    fn function_address(
        &mut self,
        tables: &mut super::super::Tables,
        instance: ty::Instance<'tcx>,
        target: Ty<'tcx>,
    ) -> Result<Rvalue, ProjectError> {
        let name = self.tcx.symbol_name(instance).name.to_owned();
        let symbol = Projection::symbol_id(tables, name, SymbolKind::Function, false);
        let value = ConstScalar::Pointer {
            target: RelocTarget::Symbol(symbol),
            addend: 0,
        };
        self.scalar_operand(tables, target, value).map(Rvalue::Use)
    }

    fn scalar_operand(
        &mut self,
        tables: &mut super::super::Tables,
        ty: Ty<'tcx>,
        value: ConstScalar,
    ) -> Result<Operand, ProjectError> {
        let layout = self.layout_id(&mut tables.layouts, ty)?;
        let value = ConstValue::Scalar(value);
        let constant = Projection::intern_constant(tables, Constant { layout, value });
        Ok(Operand::Constant(constant))
    }

    /// A wide pointer built from the thin pointer and its metadata.
    fn unsize(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        coercion: Coercion<'_, 'tcx>,
    ) -> Result<Rvalue, ProjectError> {
        let data = self.operand(tables, body, coercion.operand)?;
        let metadata = self.unsize_metadata(tables, coercion.source, coercion.target)?;
        Ok(match metadata {
            Some(metadata) => Rvalue::WidePointer { data, metadata },
            None => Rvalue::Use(data),
        })
    }

    fn unsize_metadata(
        &mut self,
        tables: &mut super::super::Tables,
        source: Ty<'tcx>,
        target: Ty<'tcx>,
    ) -> Result<Option<Operand>, ProjectError> {
        if let (Some(source), Some(target)) =
            (pointee_ty(self.tcx, source), pointee_ty(self.tcx, target))
        {
            return self.metadata_for_tails(tables, source, target);
        }
        let (ty::Adt(source_def, source_args), ty::Adt(target_def, target_args)) =
            (*source.kind(), *target.kind())
        else {
            return Err(ProjectError::Unsupported("unsizing"));
        };
        if source_def != target_def || source_def.is_enum() {
            return Err(ProjectError::Unsupported("unsizing"));
        }
        let (source_field, target_field) =
            self.unique_field_pair(source_def, source_args, target_args)?;
        self.unsize_metadata(tables, source_field, target_field)
    }

    fn unique_field_pair(
        &self,
        source_def: ty::AdtDef<'tcx>,
        source_args: ty::GenericArgsRef<'tcx>,
        target_args: ty::GenericArgsRef<'tcx>,
    ) -> Result<(Ty<'tcx>, Ty<'tcx>), ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        let fields = source_def
            .all_fields()
            .map(|field| {
                let source_field = self
                    .tcx
                    .normalize_erasing_regions(typing_env, field.ty(self.tcx, source_args));
                let size = self
                    .tcx
                    .layout_of(typing_env.as_query_input(source_field))
                    .map_err(|_| ProjectError::Unsupported("unsizing"))?
                    .size
                    .bytes();
                let target_field = self
                    .tcx
                    .normalize_erasing_regions(typing_env, field.ty(self.tcx, target_args));
                Ok((source_field, target_field, size))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut fields = fields.into_iter().filter(|(_, _, size)| *size != 0);
        let (source_field, target_field, _) =
            fields.next().ok_or(ProjectError::Unsupported("unsizing"))?;
        if fields.next().is_some() {
            return Err(ProjectError::Unsupported("unsizing"));
        }
        Ok((source_field, target_field))
    }

    fn metadata_for_tails(
        &mut self,
        tables: &mut super::super::Tables,
        source: Ty<'tcx>,
        target: Ty<'tcx>,
    ) -> Result<Option<Operand>, ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        let (source, target) = self
            .tcx
            .struct_lockstep_tails_for_codegen(source, target, typing_env);
        match (source.kind(), target.kind()) {
            (ty::Array(_, length), ty::Slice(_)) => {
                let length = length
                    .try_to_target_usize(self.tcx)
                    .ok_or(ProjectError::Unsupported("generic array length"))?;
                let length = ConstScalar::Int(u128::from(length));
                let metadata = self.scalar_operand(tables, self.tcx.types.usize, length)?;
                Ok(Some(metadata))
            }
            (ty::Dynamic(from, _), ty::Dynamic(to, _))
                if from.principal_def_id() == to.principal_def_id() =>
            {
                Ok(None)
            }
            (ty::Dynamic(..), ty::Dynamic(..)) => Err(ProjectError::Unsupported("trait upcasting")),
            (_, ty::Dynamic(predicates, _)) => {
                let metadata = self.vtable_pointer(tables, source, predicates)?;
                Ok(Some(metadata))
            }
            _ => Err(ProjectError::Unsupported("unsizing")),
        }
    }

    fn vtable_pointer(
        &mut self,
        tables: &mut super::super::Tables,
        ty: Ty<'tcx>,
        predicates: &'tcx ty::List<ty::PolyExistentialPredicate<'tcx>>,
    ) -> Result<Operand, ProjectError> {
        let principal = predicates
            .principal()
            .map(|principal| self.tcx.instantiate_bound_regions_with_erased(principal));
        let vtable = self.tcx.vtable_allocation((ty, principal));
        let alloc = self.allocation_id(tables, &mut BTreeMap::new(), vtable)?;
        let value = ConstScalar::Pointer {
            target: RelocTarget::Alloc(alloc),
            addend: 0,
        };
        let pointer = Ty::new_imm_ptr(self.tcx, self.tcx.types.u8);
        self.scalar_operand(tables, pointer, value)
    }
}
