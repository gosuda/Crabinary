//! MIR programs that the host of the execution test calls.

use instance::abi::AbiId;
use instance::constant::{AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant};
use instance::mir::{
    BinaryOp, BlockId, CastKind, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue,
};
use instance::terminator::{
    ATOMIC_ORDERING_SEQ_CST, Callee, SwitchCase, TerminatorKind, UnwindAction,
};

use super::fixture::{
    ARRAY, BOOL, CHECKED, F64, Fixture, PAIR, POINTER, TRIPLE, U32, U64, U128, UNIT, abi, assign,
    block, copy, goto, place,
};
use instance::body::SymbolId;
use instance::layout::LayoutId;

/// Calls `host_panic`; its cleanup calls `host_cleanup` and resumes.
pub(super) fn unwinds() -> Fixture {
    let call = |symbol, abi_index, target, unwind| TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(symbol),
            abi: AbiId(abi_index),
        },
        args: Vec::new(),
        destination: place(0),
        target: Some(BlockId(target)),
        unwind,
    };
    Fixture {
        symbol: "gen_unwinds",
        abis: vec![abi(&[], UNIT, true), abi(&[], UNIT, false)],
        locals: vec![UNIT],
        blocks: vec![
            block(Vec::new(), call(0, 0, 1, UnwindAction::Cleanup(BlockId(2)))),
            block(Vec::new(), TerminatorKind::Return),
            block(Vec::new(), call(1, 1, 3, UnwindAction::Continue)),
            block(Vec::new(), TerminatorKind::Resume),
        ],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec!["host_panic", "host_cleanup"],
    }
}

/// A call of a function that only LLVM defines.
pub(super) fn calls_llvm_intrinsic() -> Fixture {
    Fixture {
        symbol: "gen_pause",
        abis: vec![abi(&[], UNIT, false), abi(&[], UNIT, false)],
        locals: vec![UNIT],
        blocks: vec![
            block(
                Vec::new(),
                TerminatorKind::Call {
                    callee: Callee::Direct {
                        symbol: SymbolId(0),
                        abi: AbiId(1),
                    },
                    args: Vec::new(),
                    destination: place(0),
                    target: Some(BlockId(1)),
                    unwind: UnwindAction::Unreachable,
                },
            ),
            block(Vec::new(), TerminatorKind::Return),
        ],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec!["llvm.x86.sse2.pause"],
    }
}

/// `catch_unwind(try_fn, data, catch_fn)` through the intrinsic.
pub(super) fn catches() -> Fixture {
    let intrinsic = TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "catch_unwind".to_owned(),
            type_args: Vec::new(),
            const_args: Vec::new(),
        },
        args: vec![copy(1), copy(2), copy(3)],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    };
    Fixture {
        symbol: "gen_catches",
        abis: vec![abi(&[POINTER, POINTER, POINTER], BOOL, false)],
        locals: vec![BOOL, POINTER, POINTER, POINTER],
        blocks: vec![
            block(Vec::new(), intrinsic),
            block(Vec::new(), TerminatorKind::Return),
        ],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
    }
}

/// `(a, b) -> (b, a)`.
pub(super) fn swaps() -> Fixture {
    let pair = Rvalue::Aggregate {
        variant: 0,
        union_field: None,
        fields: vec![copy(2), copy(1)],
    };
    Fixture {
        symbol: "gen_swaps",
        abis: vec![abi(&[U64, U64], PAIR, false)],
        locals: vec![PAIR, U64, U64],
        blocks: vec![block(vec![assign(0, pair)], TerminatorKind::Return)],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
    }
}

/// `x -> [x; 3]`, returned indirectly.
pub(super) fn triples() -> Fixture {
    let fields = Rvalue::Aggregate {
        variant: 0,
        union_field: None,
        fields: vec![copy(1), copy(1), copy(1)],
    };
    Fixture {
        symbol: "gen_triples",
        abis: vec![abi(&[U64], TRIPLE, false)],
        locals: vec![TRIPLE, U64],
        blocks: vec![block(vec![assign(0, fields)], TerminatorKind::Return)],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
    }
}

fn number(value: u128, layout: LayoutId) -> Constant {
    Constant {
        layout,
        value: ConstValue::Scalar(ConstScalar::Int(value)),
    }
}

fn constant(index: u32) -> Operand {
    Operand::Constant(ConstId(index))
}

fn binary(op: BinaryOp, left: Operand, right: Operand) -> Rvalue {
    Rvalue::Binary { op, left, right }
}

fn cast(kind: CastKind, operand: Operand, layout: LayoutId) -> Rvalue {
    Rvalue::Cast {
        kind,
        operand,
        layout,
    }
}

fn field(local: u32, index: u32, layout: LayoutId) -> Operand {
    Operand::Copy(Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::Field(index),
            layout,
        }],
    })
}

fn element(local: u32, index: u32) -> Operand {
    Operand::Copy(Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::Index(LocalId(index)),
            layout: U64,
        }],
    })
}

fn intrinsic(
    name: &str,
    type_args: Vec<LayoutId>,
    const_args: Vec<u128>,
    args: Vec<Operand>,
    destination: u32,
    target: u32,
) -> TerminatorKind {
    TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: name.to_owned(),
            type_args,
            const_args,
        },
        args,
        destination: place(destination),
        target: Some(BlockId(target)),
        unwind: UnwindAction::Unreachable,
    }
}

/// Locals: 0 ret, 1 n, 2 i, 3 acc, 4 cond, 5 checked, 6 array, 7 index,
/// 8 element, 9 wide, 10 float, 11 pointer to acc, 12 old value, 13 table.
const LOCALS: [LayoutId; 14] = [
    U64, U64, U64, U64, BOOL, CHECKED, ARRAY, U64, U64, U128, F64, POINTER, U64, U64,
];

fn arithmetic_constants() -> Vec<Constant> {
    vec![
        number(0, U64),
        number(1, U64),
        number(7, U128),
        number(19, U64),
        number(13, U32),
        Constant {
            layout: U64,
            value: ConstValue::Indirect {
                alloc: AllocId(0),
                offset: 8,
            },
        },
    ]
}

/// Loops with a checked add, then exercises arrays, an atomic, 128-bit
/// arithmetic, float casts, a rotate and an allocation read.
pub(super) fn arithmetic() -> Fixture {
    let setup = vec![
        assign(2, Rvalue::Use(constant(0))),
        assign(3, Rvalue::Use(constant(0))),
    ];
    let test = vec![assign(4, binary(BinaryOp::Lt, copy(2), copy(1)))];
    let body = vec![
        assign(5, binary(BinaryOp::AddWithOverflow, copy(3), copy(2))),
        assign(3, Rvalue::Use(field(5, 0, U64))),
        assign(2, binary(BinaryOp::Add, copy(2), constant(1))),
    ];
    let after = vec![
        assign(11, Rvalue::AddressOf(place(3))),
        assign(13, Rvalue::Use(constant(5))),
    ];
    let store = vec![
        assign(
            6,
            Rvalue::Repeat {
                value: copy(3),
                count: 20,
            },
        ),
        assign(7, Rvalue::Use(constant(3))),
        assign(8, Rvalue::Use(element(6, 7))),
        assign(9, cast(CastKind::IntToInt, copy(8), U128)),
        assign(9, binary(BinaryOp::Mul, copy(9), copy(9))),
        assign(9, binary(BinaryOp::Div, copy(9), constant(2))),
        assign(8, cast(CastKind::IntToInt, copy(9), U64)),
        assign(10, cast(CastKind::IntToFloat, copy(8), F64)),
    ];
    let finish = vec![assign(8, cast(CastKind::FloatToInt, copy(10), U64))];
    let result = vec![
        assign(0, binary(BinaryOp::BitXor, copy(8), copy(12))),
        assign(0, binary(BinaryOp::BitXor, copy(0), copy(13))),
    ];
    let branch = TerminatorKind::Switch {
        value: copy(4),
        cases: vec![SwitchCase {
            value: 0,
            target: BlockId(3),
        }],
        otherwise: BlockId(2),
    };
    Fixture {
        symbol: "gen_arithmetic",
        abis: vec![abi(&[U64], U64, false)],
        locals: LOCALS.to_vec(),
        blocks: vec![
            block(setup, goto(1)),
            block(test, branch),
            block(body, goto(1)),
            block(
                after,
                intrinsic(
                    "atomic_xadd",
                    vec![U64, U64],
                    vec![ATOMIC_ORDERING_SEQ_CST],
                    vec![copy(11), constant(1)],
                    12,
                    4,
                ),
            ),
            block(
                store,
                intrinsic("sqrtf64", Vec::new(), Vec::new(), vec![copy(10)], 10, 5),
            ),
            block(
                finish,
                intrinsic(
                    "rotate_left",
                    vec![U64],
                    Vec::new(),
                    vec![copy(8), constant(4)],
                    8,
                    6,
                ),
            ),
            block(result, TerminatorKind::Return),
        ],
        constants: arithmetic_constants(),
        allocations: vec![Allocation {
            bytes: [11u64, 22, 33]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            align: 8,
            mutable: false,
            relocations: Vec::new(),
        }],
        symbols: Vec::new(),
    }
}
