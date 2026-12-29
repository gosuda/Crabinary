//! MIR-like statements, places, operands and rvalues over layout-resolved types.
//!
//! Drops, asserts and unsizing are already lowered to calls, switches and
//! aggregates by the producer.

use crate::body::SymbolId;
use crate::constant::ConstId;
use crate::layout::LayoutId;
use crate::terminator::Terminator;
use crate::wire::{wire_enum, wire_newtype, wire_struct};

/// The index of a local.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

/// The index of a basic block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

/// A source position; `file` indexes the file table of the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLoc {
    /// The file index.
    pub file: u32,
    /// The one-based line.
    pub line: u32,
    /// The one-based column.
    pub column: u32,
}

/// A basic block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The statements in order.
    pub statements: Vec<Statement>,
    /// The final control transfer.
    pub terminator: Terminator,
    /// Whether the block runs during unwinding.
    pub cleanup: bool,
}

/// A statement and its source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// The source position.
    pub loc: SourceLoc,
    /// The operation.
    pub kind: StatementKind,
}

/// A statement operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementKind {
    /// Writes an rvalue to a place.
    Assign {
        /// The destination.
        place: Place,
        /// The value.
        value: Rvalue,
    },
    /// Writes the tag of a variant.
    SetDiscriminant {
        /// The enum or coroutine.
        place: Place,
        /// The variant index.
        variant: u32,
    },
    /// Tells the optimizer that a `bool` operand is true.
    Assume(Operand),
    /// `copy_nonoverlapping` of `count` elements.
    CopyNonOverlapping {
        /// The source pointer.
        source: Operand,
        /// The destination pointer.
        destination: Operand,
        /// The element count.
        count: Operand,
    },
}

/// A memory or register location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The base local.
    pub local: LocalId,
    /// The projections from the base, outermost last.
    pub projection: Vec<Projection>,
}

/// One projection step and the type it yields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Projection {
    /// The step.
    pub kind: ProjectionKind,
    /// The type of the place after the step.
    pub layout: LayoutId,
}

/// A projection step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionKind {
    /// Through a pointer.
    Deref,
    /// A field by index.
    Field(u32),
    /// An element at the index held by a local.
    Index(LocalId),
    /// An element at a constant index.
    ConstantIndex {
        /// The index.
        offset: u64,
        /// Whether the index counts from the end.
        from_end: bool,
    },
    /// A subslice or subarray.
    Subslice {
        /// The first element.
        from: u64,
        /// The end, or the count cut from the end.
        to: u64,
        /// Whether `to` counts from the end.
        from_end: bool,
    },
    /// The fields of one variant.
    Downcast(u32),
}

/// A value used by a statement or terminator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operand {
    /// Reads a place.
    Copy(Place),
    /// Reads a place for the last time.
    Move(Place),
    /// A constant of the body.
    Constant(ConstId),
}

/// The right side of an assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rvalue {
    /// The operand itself.
    Use(Operand),
    /// An array of `count` copies.
    Repeat {
        /// The element.
        value: Operand,
        /// The length.
        count: u64,
    },
    /// The address of a place; a wide pointer for an unsized place.
    AddressOf(Place),
    /// The address of a thread-local static.
    ThreadLocalAddress(SymbolId),
    /// A conversion to `layout`.
    Cast {
        /// The conversion.
        kind: CastKind,
        /// The input.
        operand: Operand,
        /// The result type.
        layout: LayoutId,
    },
    /// A two-operand operation.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// The left operand.
        left: Operand,
        /// The right operand.
        right: Operand,
    },
    /// A one-operand operation.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// The operand.
        operand: Operand,
    },
    /// The discriminant of an enum or coroutine.
    Discriminant(Place),
    /// Builds a struct, tuple, variant, union or array of the
    /// destination type.
    Aggregate {
        /// The variant index; 0 for non-enums.
        variant: u32,
        /// The written field of a union.
        union_field: Option<u32>,
        /// The field values in declaration order.
        fields: Vec<Operand>,
    },
    /// Builds a wide pointer from a data address and metadata.
    WidePointer {
        /// The data address.
        data: Operand,
        /// The metadata, such as a length or vtable.
        metadata: Operand,
    },
}

/// A cast, after the producer resolved coercions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastKind {
    /// Integer, `bool` or `char` to integer.
    IntToInt,
    /// Integer to float.
    IntToFloat,
    /// Float to integer, saturating.
    FloatToInt,
    /// Float to float.
    FloatToFloat,
    /// Pointer to pointer; a wide pointer to a thin one keeps the address.
    PtrToPtr,
    /// Function pointer to data pointer.
    FnPtrToPtr,
    /// Pointer to integer address.
    PtrToAddress,
    /// Integer address to pointer.
    AddressToPtr,
    /// Reinterprets the bytes.
    Transmute,
}

/// A two-operand operator of MIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    /// Wrapping add.
    Add,
    /// Add that must not overflow.
    AddUnchecked,
    /// Add with an overflow flag.
    AddWithOverflow,
    /// Wrapping subtract.
    Sub,
    /// Subtract that must not overflow.
    SubUnchecked,
    /// Subtract with an overflow flag.
    SubWithOverflow,
    /// Wrapping multiply.
    Mul,
    /// Multiply that must not overflow.
    MulUnchecked,
    /// Multiply with an overflow flag.
    MulWithOverflow,
    /// Division.
    Div,
    /// Remainder.
    Rem,
    /// Bitwise exclusive or.
    BitXor,
    /// Bitwise and.
    BitAnd,
    /// Bitwise or.
    BitOr,
    /// Left shift, amount masked.
    Shl,
    /// Left shift with an in-range amount.
    ShlUnchecked,
    /// Right shift, amount masked.
    Shr,
    /// Right shift with an in-range amount.
    ShrUnchecked,
    /// Equal.
    Eq,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Not equal.
    Ne,
    /// Greater than or equal.
    Ge,
    /// Greater than.
    Gt,
    /// Three-way comparison returning `Ordering`.
    Cmp,
    /// Pointer offset in elements.
    Offset,
}

/// A one-operand operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    /// Bitwise or boolean not.
    Not,
    /// Negation.
    Neg,
    /// The metadata of a wide pointer.
    PtrMetadata,
}

wire_newtype!(LocalId, BlockId);
wire_struct!(SourceLoc { file, line, column });
wire_struct!(Block {
    statements,
    terminator,
    cleanup
});
wire_struct!(Statement { loc, kind });
wire_struct!(Place { local, projection });
wire_struct!(Projection { kind, layout });
wire_enum!(StatementKind {
    0 => Assign { place, value },
    1 => SetDiscriminant { place, variant },
    2 => Assume(operand),
    3 => CopyNonOverlapping { source, destination, count },
});
wire_enum!(ProjectionKind {
    0 => Deref,
    1 => Field(index),
    2 => Index(local),
    3 => ConstantIndex { offset, from_end },
    4 => Subslice { from, to, from_end },
    5 => Downcast(variant),
});
wire_enum!(Operand { 0 => Copy(place), 1 => Move(place), 2 => Constant(id) });
wire_enum!(Rvalue {
    0 => Use(operand),
    1 => Repeat { value, count },
    2 => AddressOf(place),
    3 => ThreadLocalAddress(symbol),
    4 => Cast { kind, operand, layout },
    5 => Binary { op, left, right },
    6 => Unary { op, operand },
    7 => Discriminant(place),
    8 => Aggregate { variant, union_field, fields },
    9 => WidePointer { data, metadata },
});
wire_enum!(CastKind {
    0 => IntToInt,
    1 => IntToFloat,
    2 => FloatToInt,
    3 => FloatToFloat,
    4 => PtrToPtr,
    5 => FnPtrToPtr,
    6 => PtrToAddress,
    7 => AddressToPtr,
    8 => Transmute,
});
wire_enum!(BinaryOp {
    0 => Add, 1 => AddUnchecked, 2 => AddWithOverflow,
    3 => Sub, 4 => SubUnchecked, 5 => SubWithOverflow,
    6 => Mul, 7 => MulUnchecked, 8 => MulWithOverflow,
    9 => Div, 10 => Rem, 11 => BitXor, 12 => BitAnd, 13 => BitOr,
    14 => Shl, 15 => ShlUnchecked, 16 => Shr, 17 => ShrUnchecked,
    18 => Eq, 19 => Lt, 20 => Le, 21 => Ne, 22 => Ge, 23 => Gt,
    24 => Cmp, 25 => Offset,
});
wire_enum!(UnaryOp { 0 => Not, 1 => Neg, 2 => PtrMetadata });
