//! MIR call target resolution and call ABI projection.

use rustc_hir::def_id::DefId;
use rustc_middle::mir::{Body as MirBody, ConstOperand, Operand as MirOperand, Place as MirPlace};
use rustc_middle::ty::consts::ConstExt;
use rustc_middle::ty::{self, Ty, TyCtxt, TypingEnv};

use instance::abi::AbiId;
use instance::body::SymbolKind;
use instance::mir::Operand;
use instance::terminator::Callee;

use super::super::Projection;
use super::super::error::ProjectError;
use super::place::place_type;
use super::value::const_bits;

/// How a call reaches its target.
pub(super) enum Resolved<'tcx> {
    /// A symbol or a function pointer.
    Known {
        /// The resolved callee.
        callee: Callee,
        /// Whether a caller-location argument is tracked.
        tracked: bool,
    },
    /// A vtable slot of the receiver.
    Virtual {
        /// The virtual instance.
        instance: ty::Instance<'tcx>,
        /// The vtable slot.
        slot: usize,
        /// Whether a caller-location argument is tracked.
        tracked: bool,
    },
    /// A drop glue with no drop function.
    NoopDropGlue,
}

impl<'tcx> Projection<'tcx> {
    pub(super) fn callee(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (func, extra): (&MirOperand<'tcx>, &'tcx ty::List<Ty<'tcx>>),
    ) -> Result<Resolved<'tcx>, ProjectError> {
        match func {
            MirOperand::Constant(constant) => self.constant_callee(tables, (constant, extra)),
            MirOperand::Copy(place) | MirOperand::Move(place) => {
                self.place_operand_callee(tables, body, (place, extra))
            }
            MirOperand::RuntimeChecks(_) => Err(ProjectError::Unsupported("runtime checks callee")),
        }
    }

    fn place_operand_callee(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        (place, extra): (&MirPlace<'tcx>, &'tcx ty::List<Ty<'tcx>>),
    ) -> Result<Resolved<'tcx>, ProjectError> {
        let pointer = self.place(tables, body, place)?;
        let ty = place_type(body, place)?;
        if let ty::FnDef(def, args) = ty.kind() {
            return self.fn_def_callee(tables, (*def, *args, extra));
        }
        let abi = self.indirect_abi(tables, (ty, extra))?;
        Ok(Resolved::Known {
            callee: Callee::Indirect {
                pointer: Operand::Copy(pointer),
                abi,
            },
            tracked: false,
        })
    }

    fn constant_callee(
        &mut self,
        tables: &mut super::super::Tables,
        (constant, extra): (&ConstOperand<'tcx>, &'tcx ty::List<Ty<'tcx>>),
    ) -> Result<Resolved<'tcx>, ProjectError> {
        match constant.const_.ty().kind() {
            ty::FnDef(def, args) => self.fn_def_callee(tables, (*def, *args, extra)),
            ty::FnPtr(..) => {
                let abi = self.indirect_abi(tables, (constant.const_.ty(), extra))?;
                Ok(Resolved::Known {
                    callee: Callee::Indirect {
                        pointer: Operand::Constant(self.constant_id(tables, constant.const_)?),
                        abi,
                    },
                    tracked: false,
                })
            }
            _ => Err(ProjectError::Unsupported("callee type")),
        }
    }

    fn fn_def_callee(
        &mut self,
        tables: &mut super::super::Tables,
        (def, binder, extra): (
            DefId,
            ty::Binder<'tcx, ty::GenericArgsRef<'tcx>>,
            &'tcx ty::List<Ty<'tcx>>,
        ),
    ) -> Result<Resolved<'tcx>, ProjectError> {
        let Some(args) = binder.no_bound_vars() else {
            return Err(ProjectError::Unsupported("higher-ranked fn callee"));
        };
        if let Some(name) = self
            .tcx
            .intrinsic(def)
            .map(|intrinsic| intrinsic.name.to_string())
        {
            return self
                .intrinsic_callee(tables, args, name)
                .map(|callee| Resolved::Known {
                    callee,
                    tracked: false,
                });
        }
        let typing_env = TypingEnv::fully_monomorphized();
        let instance = ty::Instance::try_resolve(self.tcx, typing_env, def, args)
            .ok()
            .flatten()
            .ok_or_else(|| ProjectError::Reference("unresolved callee".to_owned()))?;
        if matches!(
            instance.def,
            ty::InstanceKind::Shim(ty::ShimKind::DropGlue(_, None))
        ) {
            return Ok(Resolved::NoopDropGlue);
        }
        if matches!(instance.def, ty::InstanceKind::LlvmIntrinsic(..)) {
            let name = self.tcx.symbol_name(instance).name.to_string();
            return self
                .intrinsic_callee(tables, args, name)
                .map(|callee| Resolved::Known {
                    callee,
                    tracked: false,
                });
        }
        let tracked = instance.def.requires_caller_location(self.tcx);
        if let ty::InstanceKind::Virtual(_, slot) = instance.def {
            return Ok(Resolved::Virtual {
                instance,
                slot,
                tracked,
            });
        }
        let name = self.tcx.symbol_name(instance).name.to_owned();
        let symbol = Projection::symbol_id(tables, name, SymbolKind::Function, false);
        let abi = self.fn_abi_with(tables, instance, extra)?;
        Ok(Resolved::Known {
            callee: Callee::Direct { symbol, abi },
            tracked,
        })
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
            .map(|value| const_argument(self.tcx, value))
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
        self.fn_abi_with(tables, instance, ty::List::empty())
    }

    pub(super) fn fn_abi_with(
        &mut self,
        tables: &mut super::super::Tables,
        instance: ty::Instance<'tcx>,
        extra: &'tcx ty::List<Ty<'tcx>>,
    ) -> Result<AbiId, ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        let abi = self
            .tcx
            .fn_abi_of_instance(typing_env.as_query_input((instance, extra)))
            .map_err(|error| ProjectError::Reference(format!("call ABI: {error:?}")))?;
        self.abi_id(&mut tables.layouts, &mut tables.abis, abi)
    }

    fn indirect_abi(
        &mut self,
        tables: &mut super::super::Tables,
        (ty, extra): (Ty<'tcx>, &'tcx ty::List<Ty<'tcx>>),
    ) -> Result<AbiId, ProjectError> {
        let typing_env = TypingEnv::fully_monomorphized();
        if !matches!(ty.kind(), ty::FnPtr(..)) {
            return Err(ProjectError::Unsupported("indirect callee type"));
        }
        let sig = ty.fn_sig(self.tcx);
        let abi = self
            .tcx
            .fn_abi_of_fn_ptr(typing_env.as_query_input((sig, extra)))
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

/// The bits of one intrinsic const argument: a scalar, or the variant index of a fieldless enum such as `AtomicOrdering`.
fn const_argument<'tcx>(tcx: TyCtxt<'tcx>, value: ty::Const<'tcx>) -> Result<u128, ProjectError> {
    let Some(enumeration) = value.try_to_value().filter(|value| value.ty.is_enum()) else {
        return const_bits(tcx, value);
    };
    let constant = enumeration.destructure_adt_const();
    if constant.fields.is_empty() {
        Ok(u128::from(constant.variant.as_u32()))
    } else {
        Err(ProjectError::Unsupported("intrinsic const argument"))
    }
}
