//! Constant, allocation and static projection from the pinned const evaluator.

extern crate rustc_span;

use std::collections::BTreeMap;

use rustc_hir::def_id::DefId;
use rustc_middle::mir::Const as MirConst;
use rustc_middle::mir::ConstValue as MirValue;
use rustc_middle::mir::interpret::{
    AllocId as RefAllocId, Allocation as RefAllocation, GlobalAlloc, Scalar as MirScalar,
};
use rustc_middle::ty::{self, Ty, TyCtxt, TypingEnv};
use rustc_span::DUMMY_SP;

use instance::body::SymbolKind;
use instance::constant::{
    AllocId, ConstId, ConstScalar, ConstValue, Constant, RelocTarget, Relocation,
};

use super::Projection;
use super::error::ProjectError;

struct ConstInput<'a> {
    ty: Ty<'a>,
    leaf: Option<ty::ScalarInt>,
    size: u64,
    bytes: Option<Vec<u8>>,
}

fn raw_bytes(allocation: &RefAllocation) -> Vec<u8> {
    allocation
        .inspect_with_uninit_and_ptr_outside_interpreter(0..allocation.len())
        .to_vec()
}

fn type_size<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Result<u64, ProjectError> {
    Ok(tcx
        .layout_of(TypingEnv::fully_monomorphized().as_query_input(ty))
        .map_err(|error| ProjectError::Reference(format!("constant layout: {error:?}")))?
        .size
        .bytes())
}

fn symbol_kind(tcx: TyCtxt<'_>, alloc: RefAllocId) -> Result<SymbolKind, ProjectError> {
    match tcx.global_alloc(alloc) {
        GlobalAlloc::Function { .. } => Ok(SymbolKind::Function),
        GlobalAlloc::Static(_) => Ok(SymbolKind::Data),
        _ => Err(ProjectError::Unsupported("global allocation kind")),
    }
}

impl<'tcx> Projection<'tcx> {
    /// Converts one MIR constant into `tables.constants`.
    pub(super) fn constant_id(
        &mut self,
        tables: &mut super::Tables,
        value: MirConst<'tcx>,
    ) -> Result<ConstId, ProjectError> {
        let ty = value.ty();
        let layout = self.layout_id(&mut tables.layouts, ty)?;
        let const_value = match value {
            MirConst::Ty(_, inner) => self.ty_const_value(tables, inner)?,
            MirConst::Val(value, _) => self.mir_const_value(tables, value)?,
            MirConst::Unevaluated(..) => {
                let evaluated = self.evaluate(value)?;
                self.mir_const_value(tables, evaluated)?
            }
        };
        let constant = Constant {
            layout,
            value: const_value,
        };
        Ok(Projection::intern_constant(tables, constant))
    }

    pub(super) fn intern_constant(tables: &mut super::Tables, constant: Constant) -> ConstId {
        if let Some(index) = tables
            .constants
            .iter()
            .position(|existing| *existing == constant)
        {
            return ConstId(index.try_into().unwrap_or(u32::MAX));
        }
        tables.constants.push(constant);
        ConstId((tables.constants.len() - 1).try_into().unwrap_or(u32::MAX))
    }

    /// A `bool` constant for a session runtime check.
    pub(super) fn bool_constant(
        &mut self,
        tables: &mut super::Tables,
        value: bool,
    ) -> Result<ConstId, ProjectError> {
        let layout = self.layout_id(&mut tables.layouts, self.tcx.types.bool)?;
        let value = ConstValue::Scalar(ConstScalar::Int(u128::from(value)));
        Ok(Projection::intern_constant(
            tables,
            Constant { layout, value },
        ))
    }

    fn evaluate(&self, value: MirConst<'tcx>) -> Result<MirValue, ProjectError> {
        value
            .eval(self.tcx, TypingEnv::fully_monomorphized(), DUMMY_SP)
            .map_err(|error| ProjectError::Reference(format!("constant {value}: {error:?}")))
    }

    fn ty_const_value(
        &mut self,
        tables: &mut super::Tables,
        inner: ty::Const<'tcx>,
    ) -> Result<ConstValue, ProjectError> {
        let ty::ConstKind::Value(value) = inner.kind() else {
            return Err(ProjectError::Unsupported("unevaluated constant"));
        };
        let input = ConstInput {
            ty: value.ty,
            leaf: value.try_to_leaf(),
            size: type_size(self.tcx, value.ty)?,
            bytes: value.try_to_raw_bytes(self.tcx).map(<[u8]>::to_vec),
        };
        self.const_value(tables, input)
    }

    fn mir_const_value(
        &mut self,
        tables: &mut super::Tables,
        value: MirValue,
    ) -> Result<ConstValue, ProjectError> {
        Ok(match value {
            MirValue::Scalar(scalar) => self.scalar_value(tables, scalar)?,
            MirValue::ZeroSized => ConstValue::ZeroSized,
            MirValue::Slice { alloc_id, meta } => {
                let alloc = self.allocation_id(tables, &mut BTreeMap::new(), alloc_id)?;
                ConstValue::Pair(
                    ConstScalar::Pointer {
                        target: RelocTarget::Alloc(alloc),
                        addend: 0,
                    },
                    ConstScalar::Int(u128::from(meta)),
                )
            }
            MirValue::Indirect { alloc_id, offset } => {
                let alloc = self.allocation_id(tables, &mut BTreeMap::new(), alloc_id)?;
                ConstValue::Indirect {
                    alloc,
                    offset: offset.bytes(),
                }
            }
        })
    }

    fn scalar_value(
        &mut self,
        tables: &mut super::Tables,
        scalar: MirScalar,
    ) -> Result<ConstValue, ProjectError> {
        Ok(match scalar {
            MirScalar::Int(int) => ConstValue::Scalar(ConstScalar::Int(int.to_bits(int.size()))),
            MirScalar::Ptr(ptr, _) => self.pointer_scalar(tables, ptr)?,
        })
    }

    /// A pointer into an allocation; a `TypeId` offset has no relocation.
    fn pointer_scalar(
        &mut self,
        tables: &mut super::Tables,
        ptr: rustc_middle::mir::interpret::Pointer,
    ) -> Result<ConstValue, ProjectError> {
        let (provenance, offset) = ptr.into_raw_parts();
        let target = self.relocation_target(tables, &mut BTreeMap::new(), provenance.alloc_id())?;
        let Some(target) = target else {
            let value = ConstScalar::Int(u128::from(offset.bytes()));
            return Ok(ConstValue::Scalar(value));
        };
        let addend = i64::try_from(offset.bytes())
            .map_err(|_| ProjectError::Unsupported("pointer offset"))?;
        Ok(ConstValue::Scalar(ConstScalar::Pointer { target, addend }))
    }

    fn const_value(
        &mut self,
        tables: &mut super::Tables,
        input: ConstInput<'tcx>,
    ) -> Result<ConstValue, ProjectError> {
        if input.size == 0 {
            return Ok(ConstValue::ZeroSized);
        }
        if let Some(leaf) = input.leaf {
            let bits = leaf.to_bits(rustc_abi::Size::from_bytes(input.size));
            return Ok(ConstValue::Scalar(ConstScalar::Int(bits)));
        }
        let Some(bytes) = input.bytes else {
            return Err(ProjectError::Unsupported("aggregate constant"));
        };
        let len = bytes.len() as u128;
        let alignment = self
            .tcx
            .layout_of(TypingEnv::fully_monomorphized().as_query_input(input.ty))
            .map_err(|_| ProjectError::Unsupported("constant alignment"))?
            .align
            .abi
            .bytes();
        let alloc = Projection::push_allocation(
            tables,
            instance::constant::Allocation {
                bytes,
                align: alignment,
                mutable: false,
                relocations: Vec::new(),
            },
        );
        Ok(match input.ty.kind() {
            ty::Ref(..) => ConstValue::Pair(
                ConstScalar::Pointer {
                    target: RelocTarget::Alloc(alloc),
                    addend: 0,
                },
                ConstScalar::Int(len),
            ),
            _ => ConstValue::Indirect { alloc, offset: 0 },
        })
    }

    fn push_allocation(
        tables: &mut super::Tables,
        allocation: instance::constant::Allocation,
    ) -> AllocId {
        tables.allocations.push(allocation);
        AllocId(
            (tables.allocations.len() - 1)
                .try_into()
                .unwrap_or(u32::MAX),
        )
    }

    fn fill_relocations(
        &mut self,
        tables: &mut super::Tables,
        seen: &mut BTreeMap<u64, AllocId>,
        raw: &RefAllocation,
        local: AllocId,
    ) -> Result<(), ProjectError> {
        let mut relocations = Vec::new();
        for (offset, provenance) in raw.provenance().ptrs().iter() {
            relocations.extend(self.relocation(
                tables,
                seen,
                offset.bytes(),
                provenance.alloc_id(),
            )?);
        }
        if let Some(slot) = usize::try_from(local.0)
            .ok()
            .and_then(|index| tables.allocations.get_mut(index))
        {
            slot.relocations = relocations;
        }
        Ok(())
    }

    /// The relocation at `offset`, or `None` for a `TypeId` chunk.
    fn relocation(
        &mut self,
        tables: &mut super::Tables,
        seen: &mut BTreeMap<u64, AllocId>,
        offset: u64,
        alloc_id: rustc_middle::mir::interpret::AllocId,
    ) -> Result<Option<Relocation>, ProjectError> {
        let target = self.relocation_target(tables, seen, alloc_id)?;
        Ok(target.map(|target| Relocation {
            offset,
            target,
            addend: 0,
        }))
    }

    /// Converts a reference allocation into `tables.allocations`.
    pub(super) fn allocation_id(
        &mut self,
        tables: &mut super::Tables,
        seen: &mut BTreeMap<u64, AllocId>,
        rustc_id: RefAllocId,
    ) -> Result<AllocId, ProjectError> {
        let key = rustc_id.0.get();
        if let Some(local) = seen.get(&key) {
            return Ok(*local);
        }
        let GlobalAlloc::Memory(memory) = self.tcx.global_alloc(rustc_id) else {
            return Err(ProjectError::Unsupported("non-memory allocation"));
        };
        let raw = memory.inner();
        let local = Projection::push_allocation(
            tables,
            instance::constant::Allocation {
                bytes: raw_bytes(raw),
                align: raw.align.bytes(),
                mutable: raw.mutability.is_mut(),
                relocations: Vec::new(),
            },
        );
        seen.insert(key, local);
        self.fill_relocations(tables, seen, raw, local)?;
        Ok(local)
    }

    /// The symbol or allocation a pointer names. A type id segment has no target:
    /// its offset holds the hash bytes.
    fn relocation_target(
        &mut self,
        tables: &mut super::Tables,
        seen: &mut BTreeMap<u64, AllocId>,
        target: RefAllocId,
    ) -> Result<Option<RelocTarget>, ProjectError> {
        match self.tcx.global_alloc(target) {
            GlobalAlloc::Memory(_) => Ok(Some(RelocTarget::Alloc(
                self.allocation_id(tables, seen, target)?,
            ))),
            GlobalAlloc::Function { instance } => {
                let name = self.tcx.symbol_name(instance).name.to_owned();
                let id = Projection::symbol_id(tables, name, SymbolKind::Function, false);
                Ok(Some(RelocTarget::Symbol(id)))
            }
            GlobalAlloc::Static(did) => {
                let instance = ty::Instance::mono(self.tcx, did);
                let name = self.tcx.symbol_name(instance).name.to_owned();
                let kind = symbol_kind(self.tcx, target)?;
                let id = Projection::symbol_id(tables, name, kind, false);
                Ok(Some(RelocTarget::Symbol(id)))
            }
            GlobalAlloc::VTable(ty, predicates) => {
                let principal = predicates
                    .principal()
                    .map(|principal| self.tcx.instantiate_bound_regions_with_erased(principal));
                let vtable = self.tcx.vtable_allocation((ty, principal));
                Ok(Some(RelocTarget::Alloc(
                    self.allocation_id(tables, seen, vtable)?,
                )))
            }
            GlobalAlloc::TypeId { .. } => Ok(None),
        }
    }

    /// Converts a static initializer into `tables.allocations`.
    pub(super) fn static_allocation(
        &mut self,
        tables: &mut super::Tables,
        did: DefId,
    ) -> Result<AllocId, ProjectError> {
        let initializer = self
            .tcx
            .eval_static_initializer(did)
            .map_err(|error| ProjectError::Reference(format!("static initializer: {error:?}")))?;
        let raw = initializer.inner();
        let local = Projection::push_allocation(
            tables,
            instance::constant::Allocation {
                bytes: raw_bytes(raw),
                align: raw.align.bytes(),
                mutable: raw.mutability.is_mut(),
                relocations: Vec::new(),
            },
        );
        let mut seen = BTreeMap::new();
        self.fill_relocations(tables, &mut seen, raw, local)?;
        Ok(local)
    }

    /// Adds or reuses one symbol entry.
    pub(super) fn symbol_id(
        tables: &mut super::Tables,
        name: String,
        kind: SymbolKind,
        weak: bool,
    ) -> instance::body::SymbolId {
        let symbol = instance::body::Symbol { name, kind, weak };
        if let Some(index) = tables.symbols.iter().position(|item| *item == symbol) {
            return instance::body::SymbolId(u32::try_from(index).unwrap_or(u32::MAX));
        }
        tables.symbols.push(symbol);
        instance::body::SymbolId(u32::try_from(tables.symbols.len() - 1).unwrap_or(u32::MAX))
    }
}
