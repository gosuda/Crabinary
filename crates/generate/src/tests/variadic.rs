//! A System V variadic callee written in assembly records `AL` and the
//! argument registers that generated calls pass it.

use std::io;

use instance::abi::{AbiId, AbiRecord, Convention, PassMode, promotions};
use instance::body::SymbolId;
use instance::layout::LayoutId;
use instance::mir::{BlockId, Operand};
use instance::terminator::{Callee, TerminatorKind, UnwindAction};

use super::exec::link_and_run;
use super::fixture::{
    F32, F64, Fixture, POINTER, TRIPLE, U64, U128, UNIT, abi, arg, block, copy, layouts, place,
};

const HOST: &str = r#"
use std::sync::atomic::{AtomicU64, Ordering};

/// `AL`, `rdi`, `xmm0` and the first stack argument.
static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

core::arch::global_asm!(
    ".globl host_variadic",
    "host_variadic:",
    "movzx eax, al",
    "mov [rip + {seen}], rax",
    "mov [rip + {seen} + 8], rdi",
    "movq [rip + {seen} + 16], xmm0",
    "mov rax, [rsp + 8]",
    "mov [rip + {seen} + 24], rax",
    "ret",
    seen = sym SEEN,
);

unsafe extern "C" {
    fn host_variadic();
}

type Target = unsafe extern "C" fn();

unsafe extern "Rust" {
    safe fn gen_direct(word: u64, float: f64);
    safe fn gen_register(target: Target, word: u64, float: f32);
    safe fn gen_spilled(target: Target, word: u64, float: f64);
    safe fn gen_nine_floats(target: Target, word: u64, float: f64);
    safe fn gen_wide(target: Target, word: u64, wide: u128, float: f64);
    safe fn gen_split_wide(target: Target, word: u64, wide: u128, float: f64);
    safe fn gen_by_value(target: Target, word: u64, triple: [u64; 3], float: f64);
}

fn seen() -> [u64; 4] {
    std::array::from_fn(|index| SEEN[index].swap(0, Ordering::SeqCst))
}

fn main() {
    gen_direct(7, 2.5);
    assert_eq!(seen()[..3], [1, 7, 2.5f64.to_bits()]);
    gen_register(host_variadic, 9, 1.5);
    assert_eq!(seen()[..3], [1, 9, 1.5f64.to_bits()]);
    gen_spilled(host_variadic, 11, 3.5);
    assert_eq!(seen(), [1, 11, 3.5f64.to_bits(), 11]);
    gen_nine_floats(host_variadic, 13, 4.5);
    assert_eq!(seen()[..3], [8, 13, 4.5f64.to_bits()]);
    gen_wide(host_variadic, 15, 1 << 100, 5.5);
    assert_eq!(seen()[..3], [1, 15, 5.5f64.to_bits()]);
    gen_split_wide(host_variadic, 17, 1 << 100, 6.5);
    assert_eq!(seen()[..3], [1, 17, 6.5f64.to_bits()]);
    gen_by_value(host_variadic, 19, [1, 2, 3], 7.5);
    assert_eq!(seen()[..3], [1, 19, 7.5f64.to_bits()]);
    println!("ok");
}
"#;

/// A C variadic record with one fixed argument.
fn variadic(args: &[LayoutId]) -> AbiRecord {
    let args: Vec<_> = args.iter().copied().map(arg).collect();
    AbiRecord {
        convention: Convention::C,
        promoted: promotions(&layouts().0, &args, 1),
        args,
        ret: arg(UNIT),
        variadic: true,
        fixed_count: 1,
        can_unwind: false,
    }
}

/// A function that passes `args` of its own `params` to a variadic `callee`.
fn caller(
    symbol: &'static str,
    params: &[LayoutId],
    callee: Callee,
    args: Vec<Operand>,
    record: AbiRecord,
) -> Fixture {
    let call = TerminatorKind::Call {
        callee,
        args,
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    };
    Fixture {
        symbol,
        abis: vec![abi(params, UNIT, false), record],
        locals: [&[UNIT], params].concat(),
        blocks: vec![
            block(Vec::new(), call),
            block(Vec::new(), TerminatorKind::Return),
        ],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec!["host_variadic"],
    }
}

fn through_pointer() -> Callee {
    Callee::Indirect {
        pointer: copy(1),
        abi: AbiId(1),
    }
}

fn direct() -> Fixture {
    let callee = Callee::Direct {
        symbol: SymbolId(0),
        abi: AbiId(1),
    };
    let args = vec![copy(1), copy(2)];
    caller(
        "gen_direct",
        &[U64, F64],
        callee,
        args,
        variadic(&[U64, F64]),
    )
}

/// The function pointer follows the arguments in an integer register, and the
/// `float` is promoted to `double`.
fn register() -> Fixture {
    let params = [POINTER, U64, F32];
    let args = vec![copy(2), copy(3)];
    let record = variadic(&[U64, F32]);
    caller("gen_register", &params, through_pointer(), args, record)
}

/// A pointer call whose function pointer lands on the stack: `words`
/// integers, then `middle`, then `floats` doubles.
fn spilled(symbol: &'static str, words: usize, middle: Option<LayoutId>, floats: usize) -> Fixture {
    let mut params = vec![POINTER, U64];
    params.extend(middle);
    params.push(F64);
    let float = if middle.is_some() { 4 } else { 3 };
    let mut layouts = vec![U64; words];
    let mut args = vec![copy(2); words];
    if let Some(layout) = middle {
        layouts.push(layout);
        args.push(copy(3));
    }
    layouts.extend(vec![F64; floats]);
    args.extend(vec![copy(float); floats]);
    let mut record = variadic(&layouts);
    for value in record
        .args
        .iter_mut()
        .filter(|value| value.layout == TRIPLE)
    {
        value.mode = PassMode::Indirect {
            stack_align: Some(8),
            unsized_meta: false,
        };
    }
    caller(symbol, &params, through_pointer(), args, record)
}

fn check_variadic_calls() -> io::Result<()> {
    let fixtures = vec![
        direct(),
        register(),
        spilled("gen_spilled", 7, None, 1),
        spilled("gen_nine_floats", 7, None, 9),
        spilled("gen_wide", 7, Some(U128), 1),
        spilled("gen_split_wide", 5, Some(U128), 1),
        spilled("gen_by_value", 7, Some(TRIPLE), 1),
    ];
    link_and_run("variadic", fixtures, HOST)
}

#[test]
fn variadic_calls_pass_al_and_the_argument_registers() -> io::Result<()> {
    check_variadic_calls()
}
