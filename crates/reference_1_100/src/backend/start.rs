//! The C `main` wrapper as a B5 instance.
//!
//! Mirrors `maybe_create_entry_wrapper` in `rustc_codegen_ssa/src/base.rs`:
//! `main(argc, argv)` calls the `start` lang item with the user's `main`,
//! `argc` as `isize`, `argv` and the SIGPIPE setting, and returns its result
//! as `int`. A crate without an entry function gets none.

use super::rustc_session::config::EntryFnType;
use rustc_attr_ir::LangItem;
use rustc_middle::ty::{self, Ty, TyCtxt, TypingEnv, Unnormalized};
use rustc_span::DUMMY_SP;
use rustc_span::def_id::DefId;

use instance::abi::AbiId;
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant, RelocTarget};
use instance::layout::LayoutId;
use instance::mir::{BlockId, CastKind, LocalId, Operand, Place, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};

use super::synth::{Function, LOC, Synth, Template, block};

/// The `start` instance for the user's `main`, with its ABI added to `synth`.
fn start_call(synth: &mut Synth<'_>, main: DefId) -> Option<(String, AbiId)> {
    let tcx = synth.tcx;
    let env = TypingEnv::fully_monomorphized();
    let output = tcx.fn_sig(main).no_bound_vars()?.output().no_bound_vars()?;
    let output = tcx.normalize_erasing_regions(env, Unnormalized::new_wip(output));
    let start = ty::Instance::expect_resolve(
        tcx,
        env,
        tcx.require_lang_item(LangItem::Start, DUMMY_SP),
        tcx.mk_args(&[output.into()]),
        DUMMY_SP,
    );
    let abi = tcx
        .fn_abi_of_instance(env.as_query_input((start, ty::List::empty())))
        .ok()?;
    Some((tcx.symbol_name(start).name.to_owned(), synth.abi(abi)?))
}

fn local(id: u32) -> Place {
    Place {
        local: LocalId(id),
        projection: Vec::new(),
    }
}

fn int_cast(to: u32, from: u32, layout: LayoutId) -> Statement {
    Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: local(to),
            value: Rvalue::Cast {
                kind: CastKind::IntToInt,
                operand: Operand::Copy(local(from)),
                layout,
            },
        },
    }
}

fn wrapper(
    tcx: TyCtxt<'_>,
    (main, entry): (DefId, EntryFnType),
    template: &Template,
) -> Option<RawInstance> {
    let EntryFnType::Main { sigpipe } = entry;
    let mut synth = Synth::new(tcx);
    let argv = Ty::new_imm_ptr(tcx, Ty::new_imm_ptr(tcx, tcx.types.u8));
    let abi = synth.c_abi(&[tcx.types.i32, argv], tcx.types.i32)?;
    let (start_name, start_abi) = start_call(&mut synth, main)?;
    let parameters: Vec<LayoutId> = synth
        .record(start_abi)?
        .args
        .iter()
        .map(|arg| arg.layout)
        .collect();
    let [main_pointer, isize_layout, _, sigpipe_layout] = parameters[..] else {
        return None;
    };
    let result = synth.record(start_abi)?.ret.layout;
    let int = synth.layout(tcx.types.i32)?;
    let locals = vec![int, int, synth.layout(argv)?, isize_layout, result];
    let rust_main = tcx
        .symbol_name(ty::Instance::mono(tcx, main))
        .name
        .to_owned();
    let target = RelocTarget::Symbol(synth.function_symbol(rust_main)?);
    let symbol = synth.function_symbol(start_name)?;
    let constants = vec![
        Constant {
            layout: main_pointer,
            value: ConstValue::Scalar(ConstScalar::Pointer { target, addend: 0 }),
        },
        Constant {
            layout: sigpipe_layout,
            value: ConstValue::Scalar(ConstScalar::Int(u128::from(sigpipe))),
        },
    ];
    let call = TerminatorKind::Call {
        callee: Callee::Direct {
            symbol,
            abi: start_abi,
        },
        args: vec![
            Operand::Constant(ConstId(0)),
            Operand::Copy(local(3)),
            Operand::Copy(local(2)),
            Operand::Constant(ConstId(1)),
        ],
        destination: local(4),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Continue,
    };
    let mut enter = block(call);
    enter.statements.push(int_cast(3, 1, isize_layout));
    let mut leave = block(TerminatorKind::Return);
    leave.statements.push(int_cast(0, 4, int));
    let function = Function {
        symbol: "main".to_owned(),
        abi,
        locals,
        constants,
        blocks: vec![enter, leave],
    };
    synth.finish(function, template)
}

/// The wrapper instance, none for a crate without an entry function.
pub(super) fn instances(tcx: TyCtxt<'_>, template: &Template) -> Option<Vec<RawInstance>> {
    match tcx.entry_fn(()) {
        Some(entry) => wrapper(tcx, entry, template).map(|wrapper| vec![wrapper]),
        None => Some(Vec::new()),
    }
}
