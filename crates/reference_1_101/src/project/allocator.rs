//! Synthesized B5 forwarding shims for global and default allocator methods.

use instance::abi::{AbiId, AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::body::{BodyKind, Code, Linkage, SymbolId, SymbolKind, Visibility};
use instance::layout::LayoutId;
use instance::mir::{Block, BlockId, Operand, SourceLoc};
use instance::record::RawInstance;
use instance::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};
use receipt::keys::Pin;
use rustc_ast::expand::allocator::{
    AllocatorMethod, AllocatorTy, NO_ALLOC_SHIM_IS_UNSTABLE, default_fn_name, global_fn_name,
};
use rustc_middle::ty::{self, TyCtxt};
use rustc_span::DUMMY_SP;
use rustc_symbol_mangling::mangle_internal_symbol;

use super::ProjectionError;
use super::layout::intern_layout;
use super::shim::plain_place;
use super::tables::{BodyTables, ItemMeta};

/// Synthesizes the allocator forwarding shims when `allocator_kind_for_codegen` is active.
///
/// # Errors
///
/// Returns [`ProjectionError`] if an allocator signature overflows B5 tables.
pub fn synthesize_allocator_shims(
    tcx: TyCtxt<'_>,
    pin: &Pin,
) -> Result<Vec<RawInstance>, ProjectionError> {
    let Some(kind) = rustc_codegen_ssa::base::allocator_kind_for_codegen(tcx) else {
        return Ok(Vec::new());
    };
    let methods = rustc_codegen_ssa::base::allocator_shim_contents(tcx, kind);
    let mut shims = Vec::with_capacity(methods.len() + 1);
    for method in &methods {
        shims.push(build_allocator_method_shim(tcx, method, pin)?);
    }
    shims.push(build_unstable_alloc_marker(tcx, pin)?);
    Ok(shims)
}

fn build_allocator_method_shim(
    tcx: TyCtxt<'_>,
    method: &AllocatorMethod,
    pin: &Pin,
) -> Result<RawInstance, ProjectionError> {
    let mut tables = BodyTables::new(tcx);
    let loc = tables.source_loc(DUMMY_SP, DUMMY_SP)?;
    let usize_layout = intern_layout(&mut tables, tcx.types.usize)?;
    let ptr_ty = ty::Ty::new_mut_ptr(tcx, tcx.types.u8);
    let ptr_layout = intern_layout(&mut tables, ptr_ty)?;
    let arg_layouts = allocator_input_layouts(method, usize_layout, ptr_layout)?;
    let (ret_abi, diverges) = allocator_output_abi(&mut tables, method.output, ptr_layout)?;
    let args: Vec<ArgAbi> = arg_layouts
        .iter()
        .map(|&layout| ArgAbi {
            layout,
            mode: PassMode::Direct(Extension::None),
        })
        .collect();
    let arg_count = u32::try_from(args.len())
        .map_err(|_| ProjectionError::unknown("allocator arity overflow"))?;
    let abi_id = tables.intern_abi(AbiRecord {
        convention: Convention::Rust,
        args,
        ret: ret_abi.clone(),
        variadic: false,
        fixed_count: arg_count,
        promoted: Vec::new(),
        can_unwind: false,
    })?;
    let target_name = mangle_internal_symbol(tcx, &default_fn_name(method.name));
    let target_sym = tables.intern_symbol(target_name, SymbolKind::Function, false)?;
    let mut locals = Vec::with_capacity(1 + arg_layouts.len());
    locals.push(ret_abi.layout);
    locals.extend_from_slice(&arg_layouts);
    let call_args: Vec<Operand> = (1..=arg_count)
        .map(|idx| Operand::Move(plain_place(idx)))
        .collect();
    let blocks = allocator_forward_blocks(loc, target_sym, abi_id, call_args, diverges);
    let code = Code {
        abi: abi_id,
        locals,
        arg_count,
        blocks,
    };
    let meta = ItemMeta {
        symbol: mangle_internal_symbol(tcx, &global_fn_name(method.name)),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
    };
    Ok(tables.into_raw_instance(pin, BodyKind::Shim(code), meta))
}

fn allocator_input_layouts(
    method: &AllocatorMethod,
    usize_layout: LayoutId,
    ptr_layout: LayoutId,
) -> Result<Vec<LayoutId>, ProjectionError> {
    let mut out = Vec::with_capacity(method.inputs.len() * 2);
    for input in method.inputs {
        match input.ty {
            AllocatorTy::Layout => {
                out.push(usize_layout);
                out.push(usize_layout);
            }
            AllocatorTy::Ptr => out.push(ptr_layout),
            AllocatorTy::Usize => out.push(usize_layout),
            AllocatorTy::Never | AllocatorTy::ResultPtr | AllocatorTy::Unit => {
                return Err(ProjectionError::unknown("invalid allocator input type"));
            }
        }
    }
    Ok(out)
}

fn allocator_output_abi(
    tables: &mut BodyTables<'_>,
    output: AllocatorTy,
    ptr_layout: LayoutId,
) -> Result<(ArgAbi, bool), ProjectionError> {
    match output {
        AllocatorTy::ResultPtr => Ok((
            ArgAbi {
                layout: ptr_layout,
                mode: PassMode::Direct(Extension::None),
            },
            false,
        )),
        AllocatorTy::Unit => {
            let unit = intern_layout(tables, tables.tcx.types.unit)?;
            Ok((
                ArgAbi {
                    layout: unit,
                    mode: PassMode::Ignore,
                },
                false,
            ))
        }
        AllocatorTy::Never => {
            let never = intern_layout(tables, tables.tcx.types.never)?;
            Ok((
                ArgAbi {
                    layout: never,
                    mode: PassMode::Ignore,
                },
                true,
            ))
        }
        AllocatorTy::Layout | AllocatorTy::Usize | AllocatorTy::Ptr => {
            Err(ProjectionError::unknown("invalid allocator return type"))
        }
    }
}

fn allocator_forward_blocks(
    loc: SourceLoc,
    target_sym: SymbolId,
    abi: AbiId,
    args: Vec<Operand>,
    diverges: bool,
) -> Vec<Block> {
    let call_block = Block {
        statements: Vec::new(),
        terminator: Terminator {
            loc,
            kind: TerminatorKind::Call {
                callee: Callee::Direct {
                    symbol: target_sym,
                    abi,
                },
                args,
                destination: plain_place(0),
                target: (!diverges).then_some(BlockId(1)),
                unwind: UnwindAction::Unreachable,
            },
        },
        cleanup: false,
    };
    if diverges {
        return vec![call_block];
    }
    let ret_block = Block {
        statements: Vec::new(),
        terminator: Terminator {
            loc,
            kind: TerminatorKind::Return,
        },
        cleanup: false,
    };
    vec![call_block, ret_block]
}

fn build_unstable_alloc_marker(tcx: TyCtxt<'_>, pin: &Pin) -> Result<RawInstance, ProjectionError> {
    let mut tables = BodyTables::new(tcx);
    let loc = tables.source_loc(DUMMY_SP, DUMMY_SP)?;
    let unit_layout = intern_layout(&mut tables, tcx.types.unit)?;
    let abi_id = tables.intern_abi(AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: ArgAbi {
            layout: unit_layout,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    })?;
    let block = Block {
        statements: Vec::new(),
        terminator: Terminator {
            loc,
            kind: TerminatorKind::Return,
        },
        cleanup: false,
    };
    let code = Code {
        abi: abi_id,
        locals: vec![unit_layout],
        arg_count: 0,
        blocks: vec![block],
    };
    let meta = ItemMeta {
        symbol: mangle_internal_symbol(tcx, NO_ALLOC_SHIM_IS_UNSTABLE),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
    };
    Ok(tables.into_raw_instance(pin, BodyKind::Shim(code), meta))
}
