//! MIR call target resolution and call ABI projection.

use rustc_hir::def_id::DefId;
use rustc_middle::mir::{Body as MirBody, ConstOperand, Operand as MirOperand};
use rustc_middle::ty::{self, Ty, TypingEnv};

use instance::abi::AbiId;
use instance::body::SymbolKind;
use instance::mir::Operand;
use instance::terminator::Callee;

use super::super::Projection;
use super::super::error::ProjectError;
use super::place::place_type;
use super::value::const_bits;

impl<'tcx> Projection<'tcx> {
    pub(super) fn callee(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        func: &MirOperand<'tcx>,
    ) -> Result<Callee, ProjectError> {
        match func {
            MirOperand::Constant(constant) => self.constant_callee(tables, constant),
            MirOperand::Copy(place) | MirOperand::Move(place) => {
                let pointer = self.place(tables, body, place)?;
                let ty = place_type(body, place)?;
                let abi = self.indirect_abi(tables, ty)?;
                Ok(Callee::Indirect {
                    pointer: Operand::Copy(pointer),
                    abi,
                })
            }
            MirOperand::RuntimeChecks(_) => Err(ProjectError::Unsupported("runtime checks callee")),
        }
    }

    fn constant_callee(
        &mut self,
        tables: &mut super::super::Tables,
        constant: &ConstOperand<'tcx>,
    ) -> Result<Callee, ProjectError> {
        match constant.const_.ty().kind() {
            ty::FnDef(def, args) => self.fn_def_callee(tables, *def, *args),
            ty::FnPtr(..) => {
                let abi = self.indirect_abi(tables, constant.const_.ty())?;
                Ok(Callee::Indirect {
                    pointer: Operand::Constant(self.constant_id(tables, constant.const_)?),
                    abi,
                })
            }
            _ => Err(ProjectError::Unsupported("callee type")),
        }
    }

    fn fn_def_callee(
        &mut self,
        tables: &mut super::super::Tables,
        def: DefId,
        binder: ty::Binder<'tcx, ty::GenericArgsRef<'tcx>>,
    ) -> Result<Callee, ProjectError> {
        let Some(args) = binder.no_bound_vars() else {
            return Err(ProjectError::Unsupported("higher-ranked fn callee"));
        };
        if let Some(name) = self
            .tcx
            .intrinsic(def)
            .map(|intrinsic| intrinsic.name.to_string())
        {
            return self.intrinsic_callee(tables, args, name);
        }
        let typing_env = TypingEnv::fully_monomorphized();
        let instance = ty::Instance::resolve_for_fn_ptr(self.tcx, typing_env, def, args)
            .ok_or_else(|| ProjectError::Reference("unresolved callee".to_owned()))?;
        let name = self.tcx.symbol_name(instance).name.to_owned();
        let symbol = Projection::symbol_id(tables, name, SymbolKind::Function, false);
        let abi = self.fn_abi(tables, instance)?;
        Ok(Callee::Direct { symbol, abi })
    }

    fn intrinsic_callee(
        &mut self,
        tables: &mut super::super::Tables,
        args: ty::GenericArgsRef<'tcx>,
        name: String,
    ) -> Result<Callee, ProjectError> {
        let type_args = args
            .types()
            .map(|arg| self.layout_id(&mut tables.layouts, arg))
            .collect::<Result<Vec<_>, _>>()?;
        let const_args = args
            .consts()
            .map(|value| const_bits(self.tcx, value))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Callee::Intrinsic {
            name,
            type_args,
            const_args,
        })
    }

    pub(super) fn fn_abi(
        &mut self,
        tables: &mut super::super::Tables,
        instance: ty::Instance<'tcx>,
    ) -> Result<AbiId, ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        let abi = self
            .tcx
            .fn_abi_of_instance(typing_env.as_query_input((instance, ty::List::empty())))
            .map_err(|error| ProjectError::Reference(format!("call ABI: {error:?}")))?;
        self.abi_id(&mut tables.layouts, &mut tables.abis, abi)
    }

    fn indirect_abi(
        &mut self,
        tables: &mut super::super::Tables,
        ty: Ty<'tcx>,
    ) -> Result<AbiId, ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        if !matches!(ty.kind(), ty::FnPtr(..)) {
            return Err(ProjectError::Unsupported("indirect callee type"));
        }
        let sig = ty.fn_sig(self.tcx);
        let abi = self
            .tcx
            .fn_abi_of_fn_ptr(typing_env.as_query_input((sig, ty::List::empty())))
            .map_err(|error| ProjectError::Reference(format!("fn pointer ABI: {error:?}")))?;
        self.abi_id(&mut tables.layouts, &mut tables.abis, abi)
    }

    pub(super) fn symbol_for_def(
        &mut self,
        tables: &mut super::super::Tables,
        did: DefId,
        kind: SymbolKind,
    ) -> instance::body::SymbolId {
        let instance = ty::Instance::mono(self.tcx, did);
        let name = self.tcx.symbol_name(instance).name.to_owned();
        Projection::symbol_id(tables, name, kind, false)
    }
}
