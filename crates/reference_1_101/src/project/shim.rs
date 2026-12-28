//! Synthesized B5 shim for the C `main` entry wrapper.

use instance::abi::{AbiId, AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::body::{BodyKind, Code, Linkage, SymbolId, Visibility};
use instance::constant::{ConstScalar, ConstValue, Constant, RelocTarget};
use instance::layout::LayoutId;
use instance::mir::{
    Block, BlockId, CastKind, LocalId, Operand, Place, Rvalue, SourceLoc, Statement, StatementKind,
};
use instance::record::RawInstance;
use instance::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};
use receipt::keys::Pin;
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def_id::DefId;
use rustc_middle::ty::{self, Instance, TyCtxt, Unnormalized};
use rustc_session::config::EntryFnType;
use rustc_span::DUMMY_SP;
use rustc_structures::CrateType;

use super::ProjectionError;
use super::abi::intern_instance_abi;
use super::layout::intern_layout;
use super::tables::{BodyTables, ItemMeta};

/// Synthesizes the C `main` entry wrapper when the current unit builds an executable with `entry_fn`.
///
/// # Errors
///
/// Returns [`ProjectionError`] when `LangItem::Start` or its ABI cannot project to B5.
pub fn synthesize_entry_shim(
    tcx: TyCtxt<'_>,
    pin: &Pin,
) -> Result<Option<RawInstance>, ProjectionError> {
    if !tcx.crate_types().contains(&CrateType::Executable) {
        return Ok(None);
    }
    let Some((main_def_id, EntryFnType::Main { sigpipe })) = tcx.entry_fn(()) else {
        return Ok(None);
    };
    build_entry_shim(tcx, main_def_id, sigpipe, pin).map(Some)
}

fn build_entry_shim(
    tcx: TyCtxt<'_>,
    main_def_id: DefId,
    sigpipe: u8,
    pin: &Pin,
) -> Result<RawInstance, ProjectionError> {
    let mut tables = BodyTables::new(tcx);
    let loc = tables.source_loc(DUMMY_SP, DUMMY_SP)?;
    let start_instance = resolve_lang_start(tcx, main_def_id)?;
    let start_abi_id = intern_instance_abi(&mut tables, start_instance, ty::List::empty())?;
    let start_rec = tables.abis[start_abi_id.0 as usize].clone();
    if start_rec.args.len() != 4 {
        return Err(ProjectionError::unknown("unexpected lang_start arity"));
    }
    let fn_ptr_layout = start_rec.args[0].layout;
    let argc_isize_layout = start_rec.args[1].layout;
    let argv_ptr_layout = start_rec.args[2].layout;
    let sigpipe_layout = start_rec.args[3].layout;
    let ret_isize_layout = start_rec.ret.layout;
    let c_int_layout = intern_c_int_layout(&mut tables)?;
    let c_main_abi = intern_c_main_abi(&mut tables, c_int_layout, argv_ptr_layout)?;
    let (main_ptr_op, sigpipe_op) = intern_entry_constants(
        &mut tables,
        main_def_id,
        fn_ptr_layout,
        sigpipe_layout,
        sigpipe,
    )?;
    let start_sym = tables.intern_function_symbol(start_instance)?;
    let blocks = entry_shim_blocks(
        loc,
        start_sym,
        start_abi_id,
        main_ptr_op,
        sigpipe_op,
        argc_isize_layout,
        c_int_layout,
    );
    let code = Code {
        abi: c_main_abi,
        locals: vec![
            c_int_layout,
            c_int_layout,
            argv_ptr_layout,
            argc_isize_layout,
            ret_isize_layout,
        ],
        arg_count: 2,
        blocks,
    };
    let meta = ItemMeta {
        symbol: tcx.sess.target.options.entry_name.to_string(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
    };
    Ok(tables.into_raw_instance(pin, BodyKind::Shim(code), meta))
}

fn intern_c_main_abi(
    tables: &mut BodyTables<'_>,
    c_int_layout: LayoutId,
    argv_ptr_layout: LayoutId,
) -> Result<AbiId, ProjectionError> {
    tables.intern_abi(AbiRecord {
        convention: Convention::C,
        args: vec![
            ArgAbi {
                layout: c_int_layout,
                mode: PassMode::Direct(Extension::Sign),
            },
            ArgAbi {
                layout: argv_ptr_layout,
                mode: PassMode::Direct(Extension::None),
            },
        ],
        ret: ArgAbi {
            layout: c_int_layout,
            mode: PassMode::Direct(Extension::Sign),
        },
        variadic: false,
        fixed_count: 2,
        promoted: Vec::new(),
        can_unwind: false,
    })
}

fn intern_entry_constants(
    tables: &mut BodyTables<'_>,
    main_def_id: DefId,
    fn_ptr_layout: LayoutId,
    sigpipe_layout: LayoutId,
    sigpipe: u8,
) -> Result<(Operand, Operand), ProjectionError> {
    let rust_main_sym = tables.intern_function_symbol(Instance::mono(tables.tcx, main_def_id))?;
    let main_ptr_const = tables.push_constant(Constant {
        layout: fn_ptr_layout,
        value: ConstValue::Scalar(ConstScalar::Pointer {
            target: RelocTarget::Symbol(rust_main_sym),
            addend: 0,
        }),
    })?;
    let sigpipe_const = tables.push_constant(Constant {
        layout: sigpipe_layout,
        value: ConstValue::Scalar(ConstScalar::Int(u128::from(sigpipe))),
    })?;
    Ok((
        Operand::Constant(main_ptr_const),
        Operand::Constant(sigpipe_const),
    ))
}

fn resolve_lang_start(
    tcx: TyCtxt<'_>,
    main_def_id: DefId,
) -> Result<Instance<'_>, ProjectionError> {
    let bound_sig = tcx
        .fn_sig(main_def_id)
        .no_bound_vars()
        .ok_or_else(|| ProjectionError::unknown("late-bound main signature"))?;
    let raw_ret = bound_sig
        .output()
        .no_bound_vars()
        .ok_or_else(|| ProjectionError::unknown("late-bound main return type"))?;
    let main_ret_ty = tcx.normalize_erasing_regions(
        ty::TypingEnv::fully_monomorphized(),
        Unnormalized::new_wip(raw_ret),
    );
    let start_def_id = tcx.require_lang_item(LangItem::Start, DUMMY_SP);
    Instance::try_resolve(
        tcx,
        ty::TypingEnv::fully_monomorphized(),
        start_def_id,
        tcx.mk_args(&[main_ret_ty.into()]),
    )
    .map_err(|err| ProjectionError::unknown(format!("lang_start resolution failed: {err:?}")))?
    .ok_or_else(|| ProjectionError::unknown("unresolved lang_start instance"))
}

fn intern_c_int_layout(tables: &mut BodyTables<'_>) -> Result<LayoutId, ProjectionError> {
    let ty = match tables.tcx.sess.target.c_int_width {
        16 => tables.tcx.types.i16,
        64 => tables.tcx.types.i64,
        _ => tables.tcx.types.i32,
    };
    intern_layout(tables, ty)
}

fn entry_shim_blocks(
    loc: SourceLoc,
    start_sym: SymbolId,
    start_abi: AbiId,
    main_ptr: Operand,
    sigpipe: Operand,
    argc_isize_layout: LayoutId,
    c_int_layout: LayoutId,
) -> Vec<Block> {
    let extend_argc = Statement {
        loc,
        kind: StatementKind::Assign {
            place: plain_place(3),
            value: Rvalue::Cast {
                kind: CastKind::IntToInt,
                operand: Operand::Copy(plain_place(1)),
                layout: argc_isize_layout,
            },
        },
    };
    let call_start = Block {
        statements: vec![extend_argc],
        terminator: Terminator {
            loc,
            kind: TerminatorKind::Call {
                callee: Callee::Direct {
                    symbol: start_sym,
                    abi: start_abi,
                },
                args: vec![
                    main_ptr,
                    Operand::Move(plain_place(3)),
                    Operand::Copy(plain_place(2)),
                    sigpipe,
                ],
                destination: plain_place(4),
                target: Some(BlockId(1)),
                unwind: UnwindAction::Unreachable,
            },
        },
        cleanup: false,
    };
    let trunc_ret = Statement {
        loc,
        kind: StatementKind::Assign {
            place: plain_place(0),
            value: Rvalue::Cast {
                kind: CastKind::IntToInt,
                operand: Operand::Move(plain_place(4)),
                layout: c_int_layout,
            },
        },
    };
    let finish = Block {
        statements: vec![trunc_ret],
        terminator: Terminator {
            loc,
            kind: TerminatorKind::Return,
        },
        cleanup: false,
    };
    vec![call_start, finish]
}

pub(super) fn plain_place(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: Vec::new(),
    }
}
