//! Layout records. The producer records one layout per monomorphic,
//! region-erased type, so two equal types have equal records.

use std::collections::BTreeSet;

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
        self.same(left, right, &mut BTreeSet::new())
    }

    fn same(&self, left: LayoutId, right: LayoutId, seen: &mut BTreeSet<(u32, u32)>) -> bool {
        if left == right {
            return true;
        }
        if !seen.insert((left.0, right.0)) {
            return true;
        }
        let (Some(left_layout), Some(right_layout)) = (self.get(left), self.get(right)) else {
            return false;
        };
        left_layout.size == right_layout.size
            && left_layout.align == right_layout.align
            && left_layout.repr == right_layout.repr
            && self.fields_same(&left_layout.fields, &right_layout.fields, seen)
            && self.variants_same(&left_layout.variants, &right_layout.variants, seen)
            && self.pointee_same(left_layout.pointee, right_layout.pointee, seen)
    }

    fn pointee_same(
        &self,
        left: Option<LayoutId>,
        right: Option<LayoutId>,
        seen: &mut BTreeSet<(u32, u32)>,
    ) -> bool {
        match (left, right) {
            (None, None) => true,
            (Some(left_pointee), Some(right_pointee)) => {
                self.same(left_pointee, right_pointee, seen)
            }
            _ => false,
        }
    }

    fn fields_same(&self, left: &Fields, right: &Fields, seen: &mut BTreeSet<(u32, u32)>) -> bool {
        match (left, right) {
            (Fields::Primitive, Fields::Primitive) => true,
            (Fields::Union(left_members), Fields::Union(right_members)) => {
                left_members.len() == right_members.len()
                    && left_members.iter().zip(right_members.iter()).all(
                        |(&left_member, &right_member)| self.same(left_member, right_member, seen),
                    )
            }
            (
                Fields::Array {
                    element: left_element,
                    stride: left_stride,
                    count: left_count,
                },
                Fields::Array {
                    element: right_element,
                    stride: right_stride,
                    count: right_count,
                },
            ) => {
                left_stride == right_stride
                    && left_count == right_count
                    && self.same(*left_element, *right_element, seen)
            }
            (Fields::Offsets(left_fields), Fields::Offsets(right_fields)) => {
                left_fields.len() == right_fields.len()
                    && left_fields.iter().zip(right_fields.iter()).all(
                        |(left_field, right_field)| self.offset_same(left_field, right_field, seen),
                    )
            }
            _ => false,
        }
    }

    fn offset_same(&self, left: &Field, right: &Field, seen: &mut BTreeSet<(u32, u32)>) -> bool {
        left.offset == right.offset && self.same(left.layout, right.layout, seen)
    }

    fn variants_same(
        &self,
        left: &Variants,
        right: &Variants,
        seen: &mut BTreeSet<(u32, u32)>,
    ) -> bool {
        match (left, right) {
            (Variants::Empty, Variants::Empty) => true,
            (
                Variants::Single {
                    index: left_index,
                    discriminant: left_discriminant,
                },
                Variants::Single {
                    index: right_index,
                    discriminant: right_discriminant,
                },
            ) => left_index == right_index && left_discriminant == right_discriminant,
            (
                Variants::Multiple {
                    tag: left_tag,
                    tag_offset: left_tag_offset,
                    encoding: left_encoding,
                    variants: left_variants,
                },
                Variants::Multiple {
                    tag: right_tag,
                    tag_offset: right_tag_offset,
                    encoding: right_encoding,
                    variants: right_variants,
                },
            ) => {
                left_tag == right_tag
                    && left_tag_offset == right_tag_offset
                    && left_encoding == right_encoding
                    && left_variants.len() == right_variants.len()
                    && left_variants
                        .iter()
                        .zip(right_variants.iter())
                        .all(|pair| self.variant_same(pair.0, pair.1, seen))
            }
            _ => false,
        }
    }

    fn variant_same(
        &self,
        left: &Variant,
        right: &Variant,
        seen: &mut BTreeSet<(u32, u32)>,
    ) -> bool {
        left.discriminant == right.discriminant && self.same(left.layout, right.layout, seen)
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
