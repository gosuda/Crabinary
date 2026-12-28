//! Constant evaluation, memory allocations, vtables and static initializers.

use instance::abi::AbiRecords;
use instance::body::{
    Body, BodyKind, Linkage, StaticData, Symbol, SymbolId, SymbolKind, Visibility,
};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant, RelocTarget, Relocation,
};
use instance::layout::LayoutTable;
use instance::record::RawInstance;
use receipt::keys::Pin;
use rustc_abi::{HasDataLayout, Size};
use rustc_attr_ir::Linkage as HirLinkage;
use rustc_hir::def_id::{DefId, LOCAL_CRATE};
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::mir::interpret::{
    AllocId as RustcAllocId, ConstAllocation, GlobalAlloc, Scalar as InterpScalar, read_target_uint,
};
use rustc_middle::mir::{ConstOperand, ConstValue as MirConstValue};
use rustc_middle::ty::{ExistentialTraitRef, Instance, Ty, TyCtxt};

use super::layout::{intern_layout, layout_of};
use super::tables::{BodyTables, ItemMeta};
use super::{ProjectionError, target_descriptor};

const WORD_BYTES: usize = 8;

/// Projects one monomorphic `static` item into a [`RawInstance`].
pub(super) fn project_static(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    meta: ItemMeta,
    pin: &Pin,
) -> Result<(RawInstance, Vec<DefId>), ProjectionError> {
    let mut tables = BodyTables::new(tcx);
    let ty = Instance::mono(tcx, def_id).ty(tcx, tables.typing_env);
    intern_layout(&mut tables, ty)?;
    let const_alloc = tcx
        .eval_static_initializer(def_id)
        .map_err(|err| ProjectionError::unknown(format!("static evaluation failed: {err:?}")))?;
    let alloc = intern_const_allocation(&mut tables, None, const_alloc)?;
    let attrs = tcx.codegen_fn_attrs(def_id);
    let thread_local = attrs.flags.contains(CodegenFnAttrFlags::THREAD_LOCAL);
    let kind = BodyKind::Static(StaticData {
        alloc,
        thread_local,
    });
    let imported_statics = std::mem::take(&mut tables.imported_statics);
    Ok((tables.into_raw_instance(pin, kind, meta), imported_statics))
}

/// Evaluates and interns one MIR [`ConstOperand`].
pub(super) fn intern_const_operand<'tcx>(
    tables: &mut BodyTables<'tcx>,
    instance: Instance<'tcx>,
    operand: &ConstOperand<'tcx>,
) -> Result<ConstId, ProjectionError> {
    let mono = tables.monomorphize(instance, operand.const_);
    let ty = mono.ty();
    let evaluated = mono
        .eval(tables.tcx, tables.typing_env, operand.span)
        .map_err(|err| ProjectionError::unknown(format!("constant evaluation failed: {err:?}")))?;
    intern_const_value(tables, ty, evaluated)
}

/// Interns an already-evaluated [`MirConstValue`] of monomorphic type `ty`.
pub(super) fn intern_const_value<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty: Ty<'tcx>,
    val: MirConstValue,
) -> Result<ConstId, ProjectionError> {
    let layout = intern_layout(tables, ty)?;
    let ty_layout = layout_of(tables, ty)?;
    let value = if ty_layout.is_zst() {
        ConstValue::ZeroSized
    } else {
        project_non_zst_const(tables, val)?
    };
    tables.push_constant(Constant { layout, value })
}

/// Interns the read-only vtable allocation for `(ty, trait_ref)` and returns a pointer constant.
pub(super) fn intern_vtable_const<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty: Ty<'tcx>,
    trait_ref: Option<ExistentialTraitRef<'tcx>>,
    ptr_ty: Ty<'tcx>,
) -> Result<ConstId, ProjectionError> {
    let alloc_id = tables.tcx.vtable_allocation((ty, trait_ref));
    let alloc = intern_memory_alloc_id(tables, alloc_id)?;
    let layout = intern_layout(tables, ptr_ty)?;
    let value = ConstValue::Scalar(ConstScalar::Pointer {
        target: RelocTarget::Alloc(alloc),
        addend: 0,
    });
    tables.push_constant(Constant { layout, value })
}

fn project_non_zst_const(
    tables: &mut BodyTables<'_>,
    val: MirConstValue,
) -> Result<ConstValue, ProjectionError> {
    match val {
        MirConstValue::ZeroSized => Ok(ConstValue::ZeroSized),
        MirConstValue::Scalar(scalar) => {
            Ok(ConstValue::Scalar(project_interp_scalar(tables, scalar)?))
        }
        MirConstValue::Slice { alloc_id, meta } => {
            let target = resolve_provenance_target(tables, alloc_id)?
                .ok_or_else(|| ProjectionError::unknown("slice provenance cannot be TypeId"))?;
            let ptr = ConstScalar::Pointer { target, addend: 0 };
            Ok(ConstValue::Pair(ptr, ConstScalar::Int(u128::from(meta))))
        }
        MirConstValue::Indirect { alloc_id, offset } => {
            let alloc = intern_memory_alloc_id(tables, alloc_id)?;
            Ok(ConstValue::Indirect {
                alloc,
                offset: offset.bytes(),
            })
        }
    }
}

fn project_interp_scalar(
    tables: &mut BodyTables<'_>,
    scalar: InterpScalar,
) -> Result<ConstScalar, ProjectionError> {
    match scalar {
        InterpScalar::Int(int) => Ok(ConstScalar::Int(int.to_bits(int.size()))),
        InterpScalar::Ptr(ptr, _) => {
            let (prov, offset) = ptr.prov_and_relative_offset();
            let Some(target) = resolve_provenance_target(tables, prov.alloc_id())? else {
                return Ok(ConstScalar::Int(u128::from(offset.bytes())));
            };
            let addend = to_signed_addend(offset.bytes());
            Ok(ConstScalar::Pointer { target, addend })
        }
    }
}

pub(super) fn imported_static_slot_name(tcx: TyCtxt<'_>, def_id: DefId) -> String {
    let instance = Instance::mono(tcx, def_id);
    let symbol = tcx.symbol_name(instance).name;
    format!(
        "_rust_extern_with_linkage_{:016x}_{symbol}",
        tcx.stable_crate_id(LOCAL_CRATE)
    )
}

/// Projects the crate-wide pointer storage for one foreign static with import linkage.
pub(super) fn project_import_static_slot(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    pin: &Pin,
) -> Result<RawInstance, ProjectionError> {
    let attrs = tcx.codegen_fn_attrs(def_id);
    if attrs.import_linkage.is_none() {
        return Err(ProjectionError::unknown(
            "imported static slot requested for a non-import static",
        ));
    }
    let ptr_bytes = usize::try_from(tcx.data_layout().pointer_size().bytes())
        .map_err(|_| ProjectionError::unknown("invalid target pointer width"))?;
    if ptr_bytes != WORD_BYTES {
        return Err(ProjectionError::unknown(
            "imported static slots require 64-bit pointer relocations",
        ));
    }
    let instance = Instance::mono(tcx, def_id);
    let import_name = tcx.symbol_name(instance).name.to_owned();
    let thread_local = attrs.flags.contains(CodegenFnAttrFlags::THREAD_LOCAL);
    let import_kind = if thread_local {
        SymbolKind::ThreadLocal
    } else {
        SymbolKind::Data
    };
    let import_weak = matches!(attrs.import_linkage, Some(HirLinkage::ExternalWeak));
    let allocation = Allocation {
        bytes: vec![0; ptr_bytes],
        align: ptr_bytes as u64,
        mutable: true,
        relocations: vec![Relocation {
            offset: 0,
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }],
    };
    let body = Body {
        kind: BodyKind::Static(StaticData {
            alloc: AllocId(0),
            thread_local: false,
        }),
        symbol: imported_static_slot_name(tcx, def_id),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable::default(),
        constants: Vec::new(),
        allocations: vec![allocation],
        symbols: vec![Symbol {
            name: import_name,
            kind: import_kind,
            weak: import_weak,
        }],
        comp_dir: String::new(),
        files: Vec::new(),
        target: target_descriptor(tcx.sess),
    };
    Ok(RawInstance {
        pin: *pin,
        body,
        abis: AbiRecords(Vec::new()),
    })
}

fn intern_static_target(
    tables: &mut BodyTables<'_>,
    def_id: DefId,
) -> Result<RelocTarget, ProjectionError> {
    let attrs = tables.tcx.codegen_fn_attrs(def_id);
    if attrs.import_linkage.is_some() {
        if !tables.imported_statics.contains(&def_id) {
            tables.imported_statics.push(def_id);
        }
        let name = imported_static_slot_name(tables.tcx, def_id);
        let symbol = tables.intern_symbol(name, SymbolKind::Data, false)?;
        return Ok(RelocTarget::Symbol(symbol));
    }
    let symbol = tables.intern_static_symbol(def_id)?;
    Ok(RelocTarget::Symbol(symbol))
}

fn resolve_provenance_target(
    tables: &mut BodyTables<'_>,
    alloc_id: RustcAllocId,
) -> Result<Option<RelocTarget>, ProjectionError> {
    match tables.tcx.global_alloc(alloc_id) {
        GlobalAlloc::Memory(alloc) => {
            let id = intern_const_allocation(tables, Some(alloc_id), alloc)?;
            Ok(Some(RelocTarget::Alloc(id)))
        }
        GlobalAlloc::Function { instance } => {
            let sym = tables.intern_function_symbol(instance)?;
            Ok(Some(RelocTarget::Symbol(sym)))
        }
        GlobalAlloc::Static(def_id) => intern_static_target(tables, def_id).map(Some),
        GlobalAlloc::VTable(ty, dyn_ty) => {
            let principal = dyn_ty
                .principal()
                .map(|poly| tables.tcx.instantiate_bound_regions_with_erased(poly));
            let vtable_id = tables.tcx.vtable_allocation((ty, principal));
            let id = intern_memory_alloc_id(tables, vtable_id)?;
            Ok(Some(RelocTarget::Alloc(id)))
        }
        GlobalAlloc::TypeId { .. } => Ok(None),
    }
}

fn intern_memory_alloc_id(
    tables: &mut BodyTables<'_>,
    alloc_id: RustcAllocId,
) -> Result<AllocId, ProjectionError> {
    match tables.tcx.global_alloc(alloc_id) {
        GlobalAlloc::Memory(alloc) => intern_const_allocation(tables, Some(alloc_id), alloc),
        other => Err(ProjectionError::unknown(format!(
            "expected memory allocation for {alloc_id:?}, found {other:?}"
        ))),
    }
}

fn intern_const_allocation<'tcx>(
    tables: &mut BodyTables<'tcx>,
    key: Option<RustcAllocId>,
    const_alloc: ConstAllocation<'tcx>,
) -> Result<AllocId, ProjectionError> {
    if let Some(alloc_id) = key
        && let Some(existing) = tables.alloc_ids.get(&alloc_id)
    {
        return Ok(*existing);
    }
    let ptr_bytes = usize::try_from(tables.tcx.data_layout().pointer_size().bytes())
        .map_err(|_| ProjectionError::unknown("invalid target pointer width"))?;
    if ptr_bytes != WORD_BYTES {
        return Err(ProjectionError::unknown(
            "B5 allocations require 64-bit pointer relocations",
        ));
    }
    let id = reserve_alloc_slot(tables, key)?;
    let inner = const_alloc.inner();
    let raw = inner.inspect_with_uninit_and_ptr_outside_interpreter(0..inner.len());
    let mut bytes = sanitized_bytes(inner, raw);
    let relocations = extract_relocations(tables, inner, raw, &mut bytes)?;
    tables.allocations[id.0 as usize] = Allocation {
        bytes,
        align: inner.align.bytes(),
        mutable: inner.mutability.is_mut(),
        relocations,
    };
    Ok(id)
}

fn reserve_alloc_slot(
    tables: &mut BodyTables<'_>,
    key: Option<RustcAllocId>,
) -> Result<AllocId, ProjectionError> {
    let index = u32::try_from(tables.allocations.len())
        .map_err(|_| ProjectionError::unknown("allocation table overflow"))?;
    let id = AllocId(index);
    tables.allocations.push(Allocation {
        bytes: Vec::new(),
        align: 1,
        mutable: false,
        relocations: Vec::new(),
    });
    if let Some(alloc_id) = key {
        tables.alloc_ids.insert(alloc_id, id);
    }
    Ok(id)
}

fn sanitized_bytes(inner: &rustc_middle::mir::interpret::Allocation, raw: &[u8]) -> Vec<u8> {
    let mask = inner.init_mask();
    let mut out = Vec::with_capacity(raw.len());
    for (index, byte) in raw.iter().copied().enumerate() {
        let initialized = mask.get(Size::from_bytes(index));
        out.push(if initialized { byte } else { 0 });
    }
    out
}

fn extract_relocations(
    tables: &mut BodyTables<'_>,
    inner: &rustc_middle::mir::interpret::Allocation,
    raw: &[u8],
    bytes: &mut [u8],
) -> Result<Vec<Relocation>, ProjectionError> {
    let endian = tables.tcx.data_layout().endian;
    let mut relocations = Vec::new();
    for &(offset, prov) in inner.provenance().ptrs().iter() {
        let start = usize::try_from(offset.bytes())
            .map_err(|_| ProjectionError::unknown("relocation offset overflow"))?;
        let end = start
            .checked_add(WORD_BYTES)
            .filter(|limit| *limit <= raw.len())
            .ok_or_else(|| ProjectionError::unknown("relocation word exceeds allocation"))?;
        let Some(target) = resolve_provenance_target(tables, prov.alloc_id())? else {
            continue;
        };
        let raw_word = read_target_uint(endian, &raw[start..end])
            .map_err(|_| ProjectionError::unknown("failed reading relocation addend"))?;
        let word_u64 = u64::try_from(raw_word)
            .map_err(|_| ProjectionError::unknown("64-bit relocation addend overflow"))?;
        bytes[start..end].fill(0);
        relocations.push(Relocation {
            offset: offset.bytes(),
            target,
            addend: to_signed_addend(word_u64),
        });
    }
    Ok(relocations)
}

fn to_signed_addend(word: u64) -> i64 {
    i64::from_ne_bytes(word.to_ne_bytes())
}
