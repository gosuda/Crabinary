use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::layout::{LayoutId, LayoutTable, Repr};

use super::{single, unsigned_int};

const U64: LayoutId = LayoutId(0);
const U128: LayoutId = LayoutId(1);

fn direct(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn boundary_layouts() -> LayoutTable {
    let word = single(
        8,
        8,
        Repr::Scalar(unsigned_int(64)),
        instance::layout::Fields::Primitive,
        None,
    );
    let wide = single(
        16,
        16,
        Repr::Scalar(unsigned_int(128)),
        instance::layout::Fields::Primitive,
        None,
    );
    let pair = single(
        16,
        8,
        Repr::ScalarPair(unsigned_int(64), unsigned_int(64)),
        instance::layout::Fields::Primitive,
        None,
    );
    LayoutTable(vec![word, wide, pair])
}

fn boundary_abi(pair_after_wide: bool) -> AbiRecord {
    let mut args = (0..5).map(|_| direct(U64)).collect::<Vec<_>>();
    args.push(direct(U128));
    if pair_after_wide {
        args.push(ArgAbi {
            layout: LayoutId(2),
            mode: PassMode::Pair(Extension::None, Extension::None),
        });
    }
    AbiRecord {
        convention: Convention::Rust,
        args,
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

pub(super) fn check_pair_after_wide_integer_boundary_is_a_typed_refusal() {
    let Err(capability) = crate::abi::lower(
        &boundary_abi(true),
        &boundary_layouts(),
        CallConv::SystemV,
        &super::x86_64_triple(),
    ) else {
        panic!("an integer argument after a spilled i128 boundary is refused");
    };
    assert_eq!(capability.name(), "unknown");
}

pub(super) fn check_wide_integer_boundary_without_later_integer_is_accepted() {
    crate::abi::lower(
        &boundary_abi(false),
        &boundary_layouts(),
        CallConv::SystemV,
        &super::x86_64_triple(),
    )
    .expect("an i128 boundary without a later integer argument lowers");
}
