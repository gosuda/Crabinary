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
        let (Some(source), Some(target)) =
            (pointee_ty(coercion.source), pointee_ty(coercion.target))
        else {
            return Err(ProjectError::Unsupported("unsize of a non-pointer"));
        };
        let typing_env = TypingEnv::fully_monomorphized();
        let (source, target) = self
            .tcx
            .struct_lockstep_tails_for_codegen(source, target, typing_env);
        let data = self.operand(tables, body, coercion.operand)?;
        match (source.kind(), target.kind()) {
            (ty::Array(_, length), ty::Slice(_)) => {
                let length = length
                    .try_to_target_usize(self.tcx)
                    .ok_or(ProjectError::Unsupported("generic array length"))?;
                let length = ConstScalar::Int(u128::from(length));
                let metadata = self.scalar_operand(tables, self.tcx.types.usize, length)?;
                Ok(wide_pointer(data, metadata))
            }
            (ty::Dynamic(from, _), ty::Dynamic(to, _))
                if from.principal_def_id() == to.principal_def_id() =>
            {
                Ok(Rvalue::Use(data))
            }
            (ty::Dynamic(..), ty::Dynamic(..)) => Err(ProjectError::Unsupported("trait upcasting")),
            (_, ty::Dynamic(predicates, _)) => {
                let metadata = self.vtable_pointer(tables, source, predicates)?;
                Ok(wide_pointer(data, metadata))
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

fn wide_pointer(data: Operand, metadata: Operand) -> Rvalue {
    Rvalue::Aggregate {
        variant: 0,
        union_field: None,
        fields: vec![data, metadata],
    }
}
