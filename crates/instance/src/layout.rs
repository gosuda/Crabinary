//! Layout records. The producer records one layout per monomorphic,
//! region-erased type, so two equal types have equal records.

use crate::wire::{wire_enum, wire_newtype, wire_struct};

/// The index of a layout in the [`LayoutTable`] of a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayoutId(pub u32);

/// The layouts of one instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutTable(pub Vec<Layout>);

impl LayoutTable {
    /// The layout with this index.
    #[must_use]
    pub fn get(&self, id: LayoutId) -> Option<&Layout> {
        self.0.get(usize::try_from(id.0).ok()?)
    }

    /// Whether the two indices name the same type at machine level.
    #[must_use]
    pub fn compatible(&self, left: LayoutId, right: LayoutId) -> bool {
        left == right || matches!((self.get(left), self.get(right)), (Some(a), Some(b)) if a == b)
    }
}

/// The memory layout of one type. Sizes, alignments and offsets are in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The size; for an unsized type, the size of the sized prefix.
    pub size: u64,
    /// The alignment, a power of two.
    pub align: u64,
    /// How values of the type are passed around.
    pub repr: Repr,
    /// Where the fields are.
    pub fields: Fields,
    /// The variants of an enum or coroutine.
    pub variants: Variants,
    /// The pointed-to type of a pointer, reference or box type.
    pub pointee: Option<LayoutId>,
}

/// The value representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repr {
    /// Lives in memory.
    Memory(Tail),
    /// One scalar register value.
    Scalar(Scalar),
    /// Two scalar register values, for example a wide pointer.
    ScalarPair(Scalar, Scalar),
    /// A SIMD vector.
    Vector {
        /// The lane type.
        element: Scalar,
        /// The lane count.
        count: u64,
    },
}

/// The unsized tail of a memory type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// The type is sized.
    Sized,
    /// The tail is a slice; wide pointers carry the length.
    Slice,
    /// The tail is a trait object; wide pointers carry the vtable.
    TraitObject,
}

/// A primitive machine value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    /// An integer or `char`.
    Int {
        /// The width: 8, 16, 32, 64 or 128.
        bits: u16,
        /// Whether the integer is signed.
        signed: bool,
    },
    /// A floating-point number.
    Float {
        /// The width: 16, 32, 64 or 128.
        bits: u16,
    },
    /// A data or function address.
    Pointer,
    /// An 8-bit value that holds only 0 or 1: `bool`, or a niche tag with
    /// that range.
    Bool,
}

/// Field placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fields {
    /// No fields: scalars, `!` and trait objects.
    Primitive,
    /// All fields start at offset 0.
    Union(Vec<LayoutId>),
    /// An array or slice.
    Array {
        /// The element layout.
        element: LayoutId,
        /// The distance between elements.
        stride: u64,
        /// The length; 0 for a slice.
        count: u64,
    },
    /// Fields in declaration order at their offsets.
    Offsets(Vec<Field>),
}

/// One field of a struct, tuple, closure or variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// The offset from the start of the value.
    pub offset: u64,
    /// The field type.
    pub layout: LayoutId,
}

/// The variants of a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Variants {
    /// An uninhabited enum without variants.
    Empty,
    /// One inhabited variant; structs use index 0 and discriminant 0.
    Single {
        /// The variant index.
        index: u32,
        /// The discriminant value of that variant.
        discriminant: u128,
    },
    /// Several variants told apart by a tag.
    Multiple {
        /// The tag type.
        tag: Scalar,
        /// The tag offset.
        tag_offset: u64,
        /// How the tag encodes the variant.
        encoding: TagEncoding,
        /// The variants by index.
        variants: Vec<Variant>,
    },
}

/// One variant of a multi-variant type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    /// The variant layout, itself [`Variants::Single`].
    pub layout: LayoutId,
    /// The discriminant value.
    pub discriminant: u128,
}

/// How the tag encodes the variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagEncoding {
    /// The tag holds the discriminant.
    Direct,
    /// The tag is a niche of the untagged variant.
    Niche {
        /// The variant that stores no tag.
        untagged: u32,
        /// The first variant index stored in the niche.
        first: u32,
        /// The last variant index stored in the niche.
        last: u32,
        /// The tag value of the variant `first`.
        niche_start: u128,
    },
}

wire_newtype!(LayoutId, LayoutTable);
wire_struct!(Layout {
    size,
    align,
    repr,
    fields,
    variants,
    pointee
});
wire_struct!(Field { offset, layout });
wire_struct!(Variant {
    layout,
    discriminant
});
wire_enum!(Repr {
    0 => Memory(tail),
    1 => Scalar(value),
    2 => ScalarPair(first, second),
    3 => Vector { element, count },
});
wire_enum!(Tail { 0 => Sized, 1 => Slice, 2 => TraitObject });
wire_enum!(Scalar {
    0 => Int { bits, signed },
    1 => Float { bits },
    2 => Pointer,
    3 => Bool,
});
wire_enum!(Fields {
    0 => Primitive,
    1 => Union(members),
    2 => Array { element, stride, count },
    3 => Offsets(members),
});
wire_enum!(Variants {
    0 => Empty,
    1 => Single { index, discriminant },
    2 => Multiple { tag, tag_offset, encoding, variants },
});
wire_enum!(TagEncoding {
    0 => Direct,
    1 => Niche { untagged, first, last, niche_start },
});
