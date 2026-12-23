//! Evaluated constants, their memory and relocations.

use crate::body::SymbolId;
use crate::layout::LayoutId;
use crate::wire::{wire_enum, wire_newtype, wire_struct};

/// The index of a constant in a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConstId(pub u32);

/// The index of an allocation in a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AllocId(pub u32);

/// A constant operand value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constant {
    /// The value type.
    pub layout: LayoutId,
    /// The value.
    pub value: ConstValue,
}

/// An evaluated value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstValue {
    /// A value without bytes.
    ZeroSized,
    /// One scalar.
    Scalar(ConstScalar),
    /// The two parts of a scalar pair, for example a `&str`.
    Pair(ConstScalar, ConstScalar),
    /// The bytes of an allocation at an offset.
    Indirect {
        /// The allocation.
        alloc: AllocId,
        /// The offset of the value.
        offset: u64,
    },
    /// The producer could not evaluate the item. The verifier rejects it.
    Unresolved {
        /// The item that stayed unevaluated.
        item: String,
    },
}

/// A scalar value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstScalar {
    /// Raw bits, zero-extended; floats hold their IEEE bits.
    Int(u128),
    /// The address of a target plus an addend.
    Pointer {
        /// The pointed-to object.
        target: RelocTarget,
        /// The byte offset from its start.
        addend: i64,
    },
}

/// Memory of a constant, static or vtable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allocation {
    /// The bytes; uninitialized bytes and relocated words are zero.
    pub bytes: Vec<u8>,
    /// The alignment, a power of two.
    pub align: u64,
    /// Whether the memory is writable.
    pub mutable: bool,
    /// The pointer words inside `bytes`.
    pub relocations: Vec<Relocation>,
}

/// A 64-bit address stored inside an allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relocation {
    /// The offset of the word in the allocation.
    pub offset: u64,
    /// The pointed-to object.
    pub target: RelocTarget,
    /// The byte offset from the start of the target.
    pub addend: i64,
}

/// What a pointer points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocTarget {
    /// An allocation of the same body.
    Alloc(AllocId),
    /// A symbol of the same body.
    Symbol(SymbolId),
}

wire_newtype!(ConstId, AllocId);
wire_struct!(Constant { layout, value });
wire_struct!(Allocation {
    bytes,
    align,
    mutable,
    relocations
});
wire_struct!(Relocation {
    offset,
    target,
    addend
});
wire_enum!(ConstValue {
    0 => ZeroSized,
    1 => Scalar(scalar),
    2 => Pair(first, second),
    3 => Indirect { alloc, offset },
    4 => Unresolved { item },
});
wire_enum!(ConstScalar {
    0 => Int(bits),
    1 => Pointer { target, addend },
});
wire_enum!(RelocTarget { 0 => Alloc(alloc), 1 => Symbol(symbol) });
