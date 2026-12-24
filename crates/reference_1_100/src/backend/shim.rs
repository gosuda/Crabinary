//! The allocator shim of the reference backend as B5 instances.
//!
//! Mirrors `rustc_codegen_llvm/src/allocator.rs`: each `__rust_*` method
//! forwards its arguments to the `__rdl_*` default, and
//! `__rust_no_alloc_shim_is_unstable_v2` returns. The method list and the
//! decision whether to emit it are the pinned
//! `rustc_codegen_ssa::base` functions.

use super::rustc_ast::expand::allocator::{
    AllocatorMethod, AllocatorTy, NO_ALLOC_SHIM_IS_UNSTABLE, default_fn_name, global_fn_name,
};
use super::rustc_codegen_ssa::base::{allocator_kind_for_codegen, allocator_shim_contents};
use super::rustc_structures::CrateType;
use super::rustc_symbol_mangling::mangle_internal_symbol;
use rustc_middle::middle::dependency_format::Linkage;
use rustc_middle::ty::{Ty, TyCtxt};

use instance::mir::{BlockId, LocalId, Operand, Place};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};

use super::synth::{Function, Synth, Template, block};

fn input_types<'tcx>(tcx: TyCtxt<'tcx>, method: &AllocatorMethod) -> Option<Vec<Ty<'tcx>>> {
    let usize_ty = tcx.types.usize;
    let mut types = Vec::new();
    for input in method.inputs {
        match input.ty {
            AllocatorTy::Layout => types.extend([usize_ty, usize_ty]),
            AllocatorTy::Ptr => types.push(Ty::new_mut_ptr(tcx, tcx.types.u8)),
            AllocatorTy::Usize => types.push(usize_ty),
            AllocatorTy::Never | AllocatorTy::ResultPtr | AllocatorTy::Unit => return None,
        }
    }
    Some(types)
}

fn output_type(tcx: TyCtxt<'_>, output: AllocatorTy) -> Option<Ty<'_>> {
    match output {
        AllocatorTy::ResultPtr => Some(Ty::new_mut_ptr(tcx, tcx.types.u8)),
        AllocatorTy::Unit => Some(tcx.types.unit),
        AllocatorTy::Never => Some(tcx.types.never),
        AllocatorTy::Layout | AllocatorTy::Ptr | AllocatorTy::Usize => None,
    }
}

fn forward(tcx: TyCtxt<'_>, method: &AllocatorMethod, template: &Template) -> Option<RawInstance> {
    let inputs = input_types(tcx, method)?;
    let output = output_type(tcx, method.output)?;
    let mut synth = Synth::new(tcx);
    let abi = synth.c_abi(&inputs, output)?;
    let mut locals = vec![synth.layout(output)?];
    for input in &inputs {
        locals.push(synth.layout(*input)?);
    }
    let to = mangle_internal_symbol(tcx, &default_fn_name(method.name));
    let symbol = synth.function_symbol(to)?;
    let args = (1..=u32::try_from(inputs.len()).ok()?)
        .map(|local| Operand::Copy(place(local)))
        .collect();
    let diverges = matches!(method.output, AllocatorTy::Never);
    let call = TerminatorKind::Call {
        callee: Callee::Direct { symbol, abi },
        args,
        destination: place(0),
        target: (!diverges).then_some(BlockId(1)),
        unwind: UnwindAction::Continue,
    };
    let mut blocks = vec![block(call)];
    if !diverges {
        blocks.push(block(TerminatorKind::Return));
    }
    let function = Function {
        symbol: mangle_internal_symbol(tcx, &global_fn_name(method.name)),
        abi,
        locals,
        constants: Vec::new(),
        blocks,
    };
    synth.finish(function, template)
}

fn place(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: Vec::new(),
    }
}

fn marker(tcx: TyCtxt<'_>, template: &Template) -> Option<RawInstance> {
    let mut synth = Synth::new(tcx);
    let unit = tcx.types.unit;
    let abi = synth.c_abi(&[], unit)?;
    let function = Function {
        symbol: mangle_internal_symbol(tcx, NO_ALLOC_SHIM_IS_UNSTABLE),
        abi,
        locals: vec![synth.layout(unit)?],
        constants: Vec::new(),
        blocks: vec![block(TerminatorKind::Return)],
    };
    synth.finish(function, template)
}

/// Whether the shim can be an ordinary object of this crate. The reference
/// keeps it apart so that rlibs and dynamically linked outputs never hold
/// it; an ordinary object is wrong for those.
fn placeable(tcx: TyCtxt<'_>) -> bool {
    !tcx.crate_types().contains(&CrateType::Rlib)
        && tcx
            .dependency_formats(())
            .iter()
            .all(|(_, list)| !list.iter().any(|linkage| *linkage == Linkage::Dynamic))
}

/// The shim instances, empty when the reference would emit no shim.
pub(super) fn instances(tcx: TyCtxt<'_>, template: &Template) -> Option<Vec<RawInstance>> {
    let Some(kind) = allocator_kind_for_codegen(tcx) else {
        return Some(Vec::new());
    };
    if !placeable(tcx) {
        return None;
    }
    let mut instances = allocator_shim_contents(tcx, kind)
        .iter()
        .map(|method| forward(tcx, method, template))
        .collect::<Option<Vec<_>>>()?;
    instances.push(marker(tcx, template)?);
    Some(instances)
}
