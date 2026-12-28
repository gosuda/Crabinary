//! Strategies that reach every variant of every instance type. Indices are
//! small but unchecked: the codec must keep any value.

use crate::abi::{
    AbiId, AbiRecord, AbiRecords, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind,
};
use crate::body::{
    Body, BodyKind, Code, Linkage, StaticData, Symbol, SymbolId, SymbolKind, TargetDescriptor,
    Visibility,
};
use crate::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant, RelocTarget, Relocation,
};
use crate::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, TagEncoding, Tail, Variant,
    Variants,
};
use crate::record::RawInstance;
use proptest::collection::vec;
use proptest::option::of;
use proptest::prelude::*;
use receipt::digest::Digest;
use receipt::keys::Pin;

mod code;

fn id<T: std::fmt::Debug>(make: fn(u32) -> T) -> impl Strategy<Value = T> {
    any::<u32>().prop_map(make)
}

fn name() -> impl Strategy<Value = String> {
    "\\PC{0,4}"
}

fn scalar() -> impl Strategy<Value = Scalar> {
    prop_oneof![
        (any::<u16>(), any::<bool>()).prop_map(|(bits, signed)| Scalar::Int { bits, signed }),
        any::<u16>().prop_map(|bits| Scalar::Float { bits }),
        Just(Scalar::Pointer),
        Just(Scalar::Bool),
    ]
}

fn repr() -> impl Strategy<Value = Repr> {
    let tail = prop_oneof![
        Just(Tail::Sized),
        Just(Tail::Slice),
        Just(Tail::TraitObject)
    ];
    prop_oneof![
        tail.prop_map(Repr::Memory),
        scalar().prop_map(Repr::Scalar),
        (scalar(), scalar()).prop_map(|(a, b)| Repr::ScalarPair(a, b)),
        (scalar(), any::<u64>()).prop_map(|(element, count)| Repr::Vector { element, count }),
    ]
}

fn fields() -> impl Strategy<Value = Fields> {
    let field = (any::<u64>(), id(LayoutId)).prop_map(|(offset, layout)| Field { offset, layout });
    let array = (id(LayoutId), any::<u64>(), any::<u64>()).prop_map(|(element, stride, count)| {
        Fields::Array {
            element,
            stride,
            count,
        }
    });
    prop_oneof![
        Just(Fields::Primitive),
        vec(id(LayoutId), 0..3).prop_map(Fields::Union),
        array,
        vec(field, 0..3).prop_map(Fields::Offsets),
    ]
}

fn encoding() -> impl Strategy<Value = TagEncoding> {
    let niche = (any::<u32>(), any::<u32>(), any::<u32>(), any::<u128>()).prop_map(
        |(untagged, first, last, niche_start)| TagEncoding::Niche {
            untagged,
            first,
            last,
            niche_start,
        },
    );
    prop_oneof![Just(TagEncoding::Direct), niche]
}

fn variants() -> impl Strategy<Value = Variants> {
    let variant = (id(LayoutId), any::<u128>()).prop_map(|(layout, discriminant)| Variant {
        layout,
        discriminant,
    });
    let multiple = (scalar(), any::<u64>(), encoding(), vec(variant, 0..3)).prop_map(
        |(tag, tag_offset, encoding, variants)| Variants::Multiple {
            tag,
            tag_offset,
            encoding,
            variants,
        },
    );
    let single = (any::<u32>(), any::<u128>()).prop_map(|(index, discriminant)| Variants::Single {
        index,
        discriminant,
    });
    prop_oneof![Just(Variants::Empty), single, multiple]
}

fn layout() -> impl Strategy<Value = Layout> {
    let shape = (repr(), fields(), variants(), of(id(LayoutId)));
    (any::<u64>(), any::<u64>(), shape).prop_map(
        |(size, align, (repr, fields, variants, pointee))| Layout {
            size,
            align,
            repr,
            fields,
            variants,
            pointee,
        },
    )
}

fn reg() -> impl Strategy<Value = Reg> {
    let kind = prop_oneof![
        Just(RegKind::Integer),
        Just(RegKind::Float),
        Just(RegKind::Vector)
    ];
    (kind, any::<u64>()).prop_map(|(kind, size)| Reg { kind, size })
}

fn pass_mode() -> impl Strategy<Value = PassMode> {
    let extension = || {
        prop_oneof![
            Just(Extension::None),
            Just(Extension::Zero),
            Just(Extension::Sign)
        ]
    };
    let cast = (
        vec(reg(), 0..3),
        of(any::<u64>()),
        reg(),
        any::<u64>(),
        any::<bool>(),
    )
        .prop_map(
            |(prefix, rest_offset, rest, rest_size, rest_consecutive)| CastTarget {
                prefix,
                rest_offset,
                rest,
                rest_size,
                rest_consecutive,
            },
        );
    prop_oneof![
        Just(PassMode::Ignore),
        extension().prop_map(PassMode::Direct),
        (extension(), extension()).prop_map(|(a, b)| PassMode::Pair(a, b)),
        (any::<bool>(), cast).prop_map(|(pad_i32, cast)| PassMode::Cast { pad_i32, cast }),
        (of(any::<u64>()), any::<bool>()).prop_map(|(stack_align, unsized_meta)| {
            PassMode::Indirect {
                stack_align,
                unsized_meta,
            }
        }),
    ]
}

fn abi() -> impl Strategy<Value = AbiRecord> {
    let arg = || (id(LayoutId), pass_mode()).prop_map(|(layout, mode)| ArgAbi { layout, mode });
    let convention = prop_oneof![
        Just(Convention::Rust),
        Just(Convention::C),
        Just(Convention::Cold),
        Just(Convention::PreserveNone),
        Just(Convention::SysV64),
        Just(Convention::Win64),
    ];
    let flags = (
        any::<bool>(),
        any::<u32>(),
        any::<bool>(),
        vec(proptest::option::of(scalar()), 0..3),
    );
    (convention, vec(arg(), 0..3), arg(), flags).prop_map(
        |(convention, args, ret, (variadic, fixed_count, can_unwind, promoted))| AbiRecord {
            convention,
            args,
            ret,
            variadic,
            fixed_count,
            promoted,
            can_unwind,
        },
    )
}

fn target() -> impl Strategy<Value = RelocTarget> {
    prop_oneof![
        id(AllocId).prop_map(RelocTarget::Alloc),
        id(SymbolId).prop_map(RelocTarget::Symbol),
    ]
}

fn const_value() -> impl Strategy<Value = ConstValue> {
    let scalar = || {
        prop_oneof![
            any::<u128>().prop_map(ConstScalar::Int),
            (target(), any::<i64>())
                .prop_map(|(target, addend)| ConstScalar::Pointer { target, addend }),
        ]
    };
    prop_oneof![
        Just(ConstValue::ZeroSized),
        scalar().prop_map(ConstValue::Scalar),
        (scalar(), scalar()).prop_map(|(a, b)| ConstValue::Pair(a, b)),
        (id(AllocId), any::<u64>())
            .prop_map(|(alloc, offset)| ConstValue::Indirect { alloc, offset }),
        name().prop_map(|item| ConstValue::Unresolved { item }),
    ]
}

fn allocation() -> impl Strategy<Value = Allocation> {
    let relocation =
        (any::<u64>(), target(), any::<i64>()).prop_map(|(offset, target, addend)| Relocation {
            offset,
            target,
            addend,
        });
    let bytes = vec(any::<u8>(), 0..9);
    (bytes, any::<u64>(), any::<bool>(), vec(relocation, 0..3)).prop_map(
        |(bytes, align, mutable, relocations)| Allocation {
            bytes,
            align,
            mutable,
            relocations,
        },
    )
}

fn kind() -> impl Strategy<Value = BodyKind> {
    let code = || {
        let locals = vec(id(LayoutId), 0..3);
        (id(AbiId), locals, any::<u32>(), vec(code::block(), 0..3)).prop_map(
            |(abi, locals, arg_count, blocks)| Code {
                abi,
                locals,
                arg_count,
                blocks,
            },
        )
    };
    let data = (id(AllocId), any::<bool>()).prop_map(|(alloc, thread_local)| StaticData {
        alloc,
        thread_local,
    });
    prop_oneof![
        code().prop_map(BodyKind::Function),
        code().prop_map(BodyKind::Shim),
        data.prop_map(BodyKind::Static),
    ]
}

fn symbol() -> impl Strategy<Value = Symbol> {
    let kind = prop_oneof![
        Just(SymbolKind::Function),
        Just(SymbolKind::Data),
        Just(SymbolKind::ThreadLocal),
    ];
    (name(), kind, any::<bool>()).prop_map(|(name, kind, weak)| Symbol { name, kind, weak })
}

fn linkage() -> impl Strategy<Value = (Linkage, Visibility)> {
    let linkage = prop_oneof![
        Just(Linkage::External),
        Just(Linkage::Internal),
        Just(Linkage::LinkOnceOdr),
        Just(Linkage::WeakOdr),
        Just(Linkage::LinkOnceAny),
        Just(Linkage::WeakAny),
    ];
    let visibility = prop_oneof![
        Just(Visibility::Default),
        Just(Visibility::Hidden),
        Just(Visibility::Protected),
    ];
    (linkage, visibility)
}

fn target_descriptor() -> impl Strategy<Value = TargetDescriptor> {
    (name(), name(), vec(name(), 0..3), any::<bool>()).prop_map(|(triple, cpu, features, pic)| {
        TargetDescriptor {
            triple,
            cpu,
            features,
            pic,
        }
    })
}

fn body() -> impl Strategy<Value = Body> {
    let tables = (
        vec(layout(), 0..3),
        vec((id(LayoutId), const_value()), 0..3),
        vec(allocation(), 0..3),
        vec(symbol(), 0..3),
        name(),
        vec(name(), 0..3),
        target_descriptor(),
    );
    let head = (kind(), name(), linkage(), of(name()));
    (head, tables).prop_map(|((kind, symbol, (linkage, visibility), section), tables)| {
        let (layouts, constants, allocations, symbols, comp_dir, files, target) = tables;
        Body {
            kind,
            symbol,
            linkage,
            visibility,
            section,
            layouts: LayoutTable(layouts),
            constants: constants
                .into_iter()
                .map(|(layout, value)| Constant { layout, value })
                .collect(),
            allocations,
            symbols,
            comp_dir,
            files,
            target,
        }
    })
}

pub fn raw_instance() -> impl Strategy<Value = RawInstance> {
    (any::<[u8; 4]>(), body(), vec(abi(), 0..3)).prop_map(|(pin, body, abis)| RawInstance {
        pin: Pin::new(Digest::of(&pin)),
        body,
        abis: AbiRecords(abis),
    })
}

pub(super) fn const_id() -> impl Strategy<Value = ConstId> {
    id(ConstId)
}
