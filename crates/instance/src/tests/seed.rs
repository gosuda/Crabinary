//! A small verified instance:
//! `fn f(x: u32) -> u32 { let (y, _) = add_with_overflow(x, 1); g(y) }`
//! with a pointer to `x`, a vtable-like allocation and a cleanup block.

use crate::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use crate::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use crate::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant, RelocTarget, Relocation,
};
use crate::layout::{Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use crate::mir::{
    BinaryOp, Block, BlockId, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue,
    SourceLoc, Statement, StatementKind,
};
use crate::record::RawInstance;
use crate::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};
use receipt::digest::Digest;
use receipt::keys::Pin;

pub const U32: LayoutId = LayoutId(0);
pub const PAIR: LayoutId = LayoutId(1);
pub const BOOL: LayoutId = LayoutId(2);
pub const PTR: LayoutId = LayoutId(3);

pub fn pin() -> Pin {
    Pin::new(Digest::of(b"reference compiler"))
}

fn scalar(size: u64, repr: Scalar, pointee: Option<LayoutId>) -> Layout {
    Layout {
        size,
        align: size,
        repr: Repr::Scalar(repr),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee,
    }
}

fn int(bits: u16) -> Scalar {
    Scalar::Int {
        bits,
        signed: false,
    }
}

fn layouts() -> LayoutTable {
    let fields = Fields::Offsets(vec![
        Field {
            offset: 0,
            layout: U32,
        },
        Field {
            offset: 4,
            layout: BOOL,
        },
    ]);
    let pair = Layout {
        repr: Repr::ScalarPair(int(32), int(8)),
        fields,
        align: 4,
        ..scalar(8, int(32), None)
    };
    LayoutTable(vec![
        scalar(4, int(32), None),
        pair,
        scalar(1, int(8), None),
        scalar(8, Scalar::Pointer, Some(U32)),
    ])
}

pub fn place(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: Vec::new(),
    }
}

pub const LOC: SourceLoc = SourceLoc {
    file: 0,
    line: 1,
    column: 1,
};

pub fn assign(local: u32, value: Rvalue) -> Statement {
    Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(local),
            value,
        },
    }
}

fn block(statements: Vec<Statement>, kind: TerminatorKind, cleanup: bool) -> Block {
    Block {
        statements,
        terminator: Terminator { loc: LOC, kind },
        cleanup,
    }
}

fn call() -> TerminatorKind {
    let sum = Place {
        projection: vec![Projection {
            kind: ProjectionKind::Field(0),
            layout: U32,
        }],
        ..place(2)
    };
    TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(0),
        },
        args: vec![Operand::Move(sum)],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Cleanup(BlockId(2)),
    }
}

fn code() -> Code {
    let add = Rvalue::Binary {
        op: BinaryOp::AddWithOverflow,
        left: Operand::Copy(place(1)),
        right: Operand::Constant(ConstId(0)),
    };
    let statements = vec![assign(2, add), assign(3, Rvalue::AddressOf(place(1)))];
    Code {
        abi: AbiId(0),
        locals: vec![U32, U32, PAIR, PTR],
        arg_count: 1,
        blocks: vec![
            block(statements, call(), false),
            block(Vec::new(), TerminatorKind::Return, false),
            block(Vec::new(), TerminatorKind::Resume, true),
        ],
    }
}

fn constants() -> Vec<Constant> {
    let pointer = ConstScalar::Pointer {
        target: RelocTarget::Alloc(AllocId(0)),
        addend: 0,
    };
    vec![
        Constant {
            layout: U32,
            value: ConstValue::Scalar(ConstScalar::Int(1)),
        },
        Constant {
            layout: PTR,
            value: ConstValue::Scalar(pointer),
        },
    ]
}

fn table() -> Allocation {
    Allocation {
        bytes: vec![0; 8],
        align: 8,
        mutable: false,
        relocations: vec![Relocation {
            offset: 0,
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }],
    }
}

fn abi() -> AbiRecord {
    let value = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    AbiRecord {
        convention: Convention::Rust,
        args: vec![value.clone()],
        ret: value,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: true,
    }
}

pub fn raw() -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(code()),
        symbol: "_RNvC1a1f".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layouts(),
        constants: constants(),
        allocations: vec![table()],
        symbols: vec![Symbol {
            name: "_RNvC1a1g".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        comp_dir: "/workspace".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: "x86-64".to_owned(),
            features: vec!["sse2".to_owned()],
            pic: true,
        },
    };
    RawInstance {
        pin: pin(),
        body,
        abis: AbiRecords(vec![abi()]),
    }
}
