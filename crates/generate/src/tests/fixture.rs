//! Builders for verified instance fixtures.

use std::io;

use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::{Allocation, Constant};
use instance::key::Options;
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants,
};
use instance::mir::{
    Block, BlockId, LocalId, Operand, Place, Rvalue, SourceLoc, Statement, StatementKind,
};
use instance::record::RawInstance;
use instance::terminator::{Terminator, TerminatorKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::generate;

pub(crate) const UNIT: LayoutId = LayoutId(0);
pub(crate) const U64: LayoutId = LayoutId(1);
pub(crate) const BOOL: LayoutId = LayoutId(2);
pub(crate) const U128: LayoutId = LayoutId(3);
pub(crate) const F64: LayoutId = LayoutId(4);
pub(crate) const CHECKED: LayoutId = LayoutId(5);
pub(crate) const ARRAY: LayoutId = LayoutId(6);
pub(crate) const POINTER: LayoutId = LayoutId(7);
pub(crate) const U32: LayoutId = LayoutId(8);
pub(crate) const TRIPLE: LayoutId = LayoutId(9);
pub(crate) const PAIR: LayoutId = LayoutId(10);
pub(crate) const F32: LayoutId = LayoutId(11);

pub(crate) const LOC: SourceLoc = SourceLoc {
    file: 0,
    line: 7,
    column: 3,
};

fn leaf(size: u64, repr: Repr) -> Layout {
    Layout {
        size,
        align: size.clamp(1, 16),
        repr,
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn int(bits: u16) -> Layout {
    let scalar = Scalar::Int {
        bits,
        signed: false,
    };
    leaf(u64::from(bits / 8), Repr::Scalar(scalar))
}

fn array(element: LayoutId, count: u64) -> Layout {
    let mut layout = leaf(count * 8, Repr::Memory(Tail::Sized));
    layout.align = 8;
    layout.fields = Fields::Array {
        element,
        stride: 8,
        count,
    };
    layout
}

fn tuple(size: u64, repr: Repr, fields: &[(u64, LayoutId)]) -> Layout {
    let mut layout = leaf(size, repr);
    layout.align = 8;
    let fields = fields
        .iter()
        .map(|&(offset, layout)| Field { offset, layout })
        .collect();
    layout.fields = Fields::Offsets(fields);
    layout
}

pub(crate) fn layouts() -> LayoutTable {
    let word = Scalar::Int {
        bits: 64,
        signed: false,
    };
    let flag = Scalar::Bool;
    let mut unit = leaf(0, Repr::Memory(Tail::Sized));
    unit.fields = Fields::Offsets(Vec::new());
    let mut pointer = leaf(8, Repr::Scalar(Scalar::Pointer));
    pointer.pointee = Some(U64);
    let checked = tuple(16, Repr::ScalarPair(word, flag), &[(0, U64), (8, BOOL)]);
    let triple = tuple(
        24,
        Repr::Memory(Tail::Sized),
        &[(0, U64), (8, U64), (16, U64)],
    );
    let pair = tuple(16, Repr::ScalarPair(word, word), &[(0, U64), (8, U64)]);
    LayoutTable(vec![
        unit,
        int(64),
        leaf(1, Repr::Scalar(Scalar::Bool)),
        int(128),
        leaf(8, Repr::Scalar(Scalar::Float { bits: 64 })),
        checked,
        array(U64, 20),
        pointer,
        int(32),
        triple,
        pair,
        leaf(4, Repr::Scalar(Scalar::Float { bits: 32 })),
    ])
}

pub(crate) fn arg(layout: LayoutId) -> ArgAbi {
    let mode = match layout {
        UNIT => PassMode::Ignore,
        CHECKED | PAIR => PassMode::Pair(Extension::None, Extension::None),
        TRIPLE => PassMode::Indirect {
            stack_align: None,
            unsized_meta: false,
        },
        BOOL => PassMode::Direct(Extension::Zero),
        _ => PassMode::Direct(Extension::None),
    };
    ArgAbi { layout, mode }
}

pub(crate) fn abi(args: &[LayoutId], ret: LayoutId, can_unwind: bool) -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: args.iter().copied().map(arg).collect(),
        ret: arg(ret),
        variadic: false,
        fixed_count: u32::try_from(args.len()).unwrap_or(u32::MAX),
        promoted: Vec::new(),
        can_unwind,
    }
}

pub(crate) fn place(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: Vec::new(),
    }
}

pub(crate) fn copy(local: u32) -> Operand {
    Operand::Copy(place(local))
}

pub(crate) fn assign(local: u32, value: Rvalue) -> Statement {
    Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(local),
            value,
        },
    }
}

pub(crate) fn block(statements: Vec<Statement>, kind: TerminatorKind) -> Block {
    Block {
        statements,
        terminator: Terminator { loc: LOC, kind },
        cleanup: false,
    }
}

pub(crate) fn goto(target: u32) -> TerminatorKind {
    TerminatorKind::Goto(BlockId(target))
}

/// One function fixture; the first ABI record is its own signature.
pub(crate) struct Fixture {
    pub(crate) symbol: &'static str,
    pub(crate) abis: Vec<AbiRecord>,
    pub(crate) locals: Vec<LayoutId>,
    pub(crate) blocks: Vec<Block>,
    pub(crate) constants: Vec<Constant>,
    pub(crate) allocations: Vec<Allocation>,
    pub(crate) symbols: Vec<&'static str>,
}

impl Fixture {
    pub(crate) fn raw(self) -> (RawInstance, Pin) {
        let pin = Pin::new(Digest::of(b"crab generate execution test"));
        let arg_count = self.abis.first().map_or(0, |record| record.args.len());
        let code = Code {
            abi: AbiId(0),
            locals: self.locals,
            arg_count: u32::try_from(arg_count).unwrap_or(u32::MAX),
            blocks: self.blocks,
        };
        let symbols = self
            .symbols
            .iter()
            .map(|name| Symbol {
                name: (*name).to_owned(),
                kind: SymbolKind::Function,
                weak: false,
            })
            .collect();
        let body = Body {
            kind: BodyKind::Function(code),
            symbol: self.symbol.to_owned(),
            linkage: Linkage::External,
            visibility: Visibility::Default,
            section: None,
            layouts: layouts(),
            constants: self.constants,
            allocations: self.allocations,
            symbols,
            comp_dir: ".".to_owned(),
            files: vec!["src/main.rs".to_owned()],
            target: TargetDescriptor {
                triple: super::X86_64_LINUX.to_owned(),
                cpu: super::cpu_for_triple(super::X86_64_LINUX).to_owned(),
                features: Vec::new(),
                pic: true,
            },
        };
        let raw = RawInstance {
            pin,
            body,
            abis: AbiRecords(self.abis),
        };
        (raw, pin)
    }

    /// Verifies, generates and emits the relocatable object.
    pub(crate) fn object(self) -> io::Result<Vec<u8>> {
        let symbol = self.symbol;
        let (raw, pin) = self.raw();
        let (verified, abis) = instance::verify::verify(raw, &pin)
            .map_err(|error| io::Error::other(format!("verify {symbol}: {error:?}")))?;
        let options = Options {
            debug_lines: true,
            ..super::checked_options()
        };
        generate(verified, abis, options)
            .map_err(|capability| io::Error::other(format!("generate {symbol}: {capability:?}")))?
            .emit()
            .map_err(io::Error::other)
    }
}
