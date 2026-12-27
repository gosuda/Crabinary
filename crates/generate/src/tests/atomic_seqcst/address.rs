use instance::body::{SymbolId, SymbolKind};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant, RelocTarget,
};

use super::*;

fn with_address_pointee(mut raw: RawInstance, pointee: Option<LayoutId>) -> RawInstance {
    raw.body.layouts.0[PTR.0 as usize].pointee = pointee;
    raw
}

fn load_raw() -> RawInstance {
    raw(false, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST, 0])
}

fn store_raw() -> RawInstance {
    raw(true, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST, 0])
}

fn exchange_raw() -> RawInstance {
    xchg::xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn rmw_raw() -> RawInstance {
    integer::integer_rmw_raw(
        "atomic_xadd",
        X86_64_LINUX,
        U64,
        vec![ATOMIC_ORDERING_SEQ_CST],
    )
}

fn address_cases(pointee: Option<LayoutId>) -> Vec<RawInstance> {
    [load_raw(), store_raw(), exchange_raw(), rmw_raw()]
        .into_iter()
        .map(|raw| with_address_pointee(raw, pointee))
        .collect()
}

fn with_address_layout(mut raw: RawInstance, size: u64, align: u64) -> RawInstance {
    raw.body.layouts.0[PTR.0 as usize].size = size;
    raw.body.layouts.0[PTR.0 as usize].align = align;
    raw
}

fn address_layout_cases(size: u64, align: u64) -> Vec<RawInstance> {
    [load_raw(), store_raw(), exchange_raw(), rmw_raw()]
        .into_iter()
        .map(|raw| with_address_layout(raw, size, align))
        .collect()
}

fn integer_address_with_pointee(mut raw: RawInstance) -> RawInstance {
    raw.body.layouts.0[U64.0 as usize].pointee = Some(U64);
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn integer_address_cases() -> Vec<RawInstance> {
    [load_raw(), store_raw(), exchange_raw(), rmw_raw()]
        .into_iter()
        .map(integer_address_with_pointee)
        .collect()
}

fn with_value_layout(mut raw: RawInstance, size: u64, align: u64) -> RawInstance {
    raw.body.layouts.0[U64.0 as usize].size = size;
    raw.body.layouts.0[U64.0 as usize].align = align;
    raw
}

fn value_layout_cases(size: u64, align: u64) -> Vec<RawInstance> {
    [load_raw(), store_raw(), exchange_raw(), rmw_raw()]
        .into_iter()
        .map(|raw| with_value_layout(raw, size, align))
        .collect()
}

fn projected_address(mut raw: RawInstance) -> RawInstance {
    let parent_layout = LayoutId(
        u32::try_from(raw.body.layouts.0.len()).expect("the atomic layout count fits u32"),
    );
    raw.body.layouts.0.push(Layout {
        size: 8,
        align: 8,
        repr: Repr::Memory(instance::layout::Tail::Sized),
        fields: Fields::Offsets(vec![instance::layout::Field {
            offset: 0,
            layout: PTR,
        }]),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    });
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    code.locals.push(parent_layout);
    let mut projected =
        place(u32::try_from(code.locals.len() - 1).expect("the local count fits u32"));
    projected.projection.push(instance::mir::Projection {
        kind: instance::mir::ProjectionKind::Field(0),
        layout: PTR,
    });
    let TerminatorKind::Call { args, .. } = &mut code.blocks[0].terminator.kind else {
        panic!("the atomic test entry is a call")
    };
    args[0] = Operand::Copy(projected);
    raw
}

fn projected_address_cases() -> Vec<RawInstance> {
    [load_raw(), store_raw(), exchange_raw(), rmw_raw()]
        .into_iter()
        .map(projected_address)
        .collect()
}

fn check_refusals(cases: Vec<RawInstance>, label: &str) {
    for (index, raw) in cases.into_iter().enumerate() {
        let error = generate_raw(raw).expect_err("a malformed atomic memory shape is refused");
        assert_eq!(error.name(), "atomics", "{label} case {index}");
    }
}

fn constant_value_address_raw(mut raw: RawInstance, value: ConstValue) -> RawInstance {
    raw.body.constants.push(Constant {
        layout: PTR,
        value,
    });
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    let TerminatorKind::Call { args, .. } = &mut code.blocks[0].terminator.kind else {
        panic!("the atomic test entry is a call")
    };
    args[0] = Operand::Constant(ConstId(0));
    raw
}

fn constant_address_raw(
    mut raw: RawInstance,
    len: usize,
    align: u64,
    mutable: bool,
    addend: i64,
) -> RawInstance {
    raw.body.allocations.push(Allocation {
        bytes: vec![0; len],
        align,
        mutable,
        relocations: Vec::new(),
    });
    constant_value_address_raw(
        raw,
        ConstValue::Scalar(ConstScalar::Pointer {
            target: RelocTarget::Alloc(AllocId(0)),
            addend,
        }),
    )
}

fn constant_address_cases(len: usize, align: u64, mutable: bool, addend: i64) -> Vec<RawInstance> {
    [load_raw(), store_raw(), exchange_raw(), rmw_raw()]
        .into_iter()
        .map(|raw| constant_address_raw(raw, len, align, mutable, addend))
        .collect()
}

fn small_constant_address_cases() -> Vec<RawInstance> {
    [
        raw(false, X86_64_LINUX, U8, vec![ATOMIC_ORDERING_SEQ_CST, 0]),
        raw(true, X86_64_LINUX, U8, vec![ATOMIC_ORDERING_SEQ_CST, 0]),
        xchg::xchg_raw(X86_64_LINUX, U8, vec![ATOMIC_ORDERING_SEQ_CST]),
        integer::integer_rmw_raw(
            "atomic_xadd",
            X86_64_LINUX,
            U8,
            vec![ATOMIC_ORDERING_SEQ_CST],
        ),
    ]
    .into_iter()
    .map(|raw| constant_address_raw(raw, 2, 4, true, 1))
    .collect()
}

fn integer_constant_address_raw(raw: RawInstance) -> RawInstance {
    constant_value_address_raw(
        raw,
        ConstValue::Scalar(ConstScalar::Int(0x1000)),
    )
}

fn symbol_constant_address_raw(mut raw: RawInstance) -> RawInstance {
    raw.body.symbols.push(Symbol {
        name: "atomic_data".to_owned(),
        kind: SymbolKind::Data,
        weak: false,
    });
    constant_value_address_raw(
        raw,
        ConstValue::Scalar(ConstScalar::Pointer {
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }),
    )
}

fn zero_sized_constant_address_raw(raw: RawInstance) -> RawInstance {
    constant_value_address_raw(raw, ConstValue::ZeroSized)
}

fn nonallocation_constant_address_cases() -> Vec<RawInstance> {
    let mut cases = Vec::new();
    for raw in [load_raw(), store_raw(), exchange_raw(), rmw_raw()] {
        cases.push(integer_constant_address_raw(raw.clone()));
        cases.push(symbol_constant_address_raw(raw.clone()));
        cases.push(zero_sized_constant_address_raw(raw));
    }
    cases
}

fn check_constant_allocation_accepts(cases: Vec<RawInstance>, label: &str) {
    for (index, raw) in cases.into_iter().enumerate() {
        generate_raw(raw).unwrap_or_else(|error| {
            panic!("{label} constant allocation case {index} lowers: {error:?}")
        });
    }
}

pub(super) fn check_atomic_constant_allocations_are_checked() {
    for valid in [(8, 8, true, 0), (16, 16, true, 8), (8, 4096, true, 0)] {
        let (len, align, mutable, addend) = valid;
        check_constant_allocation_accepts(
            constant_address_cases(len, align, mutable, addend),
            "valid mutable",
        );
    }
    check_constant_allocation_accepts(
        vec![constant_address_raw(load_raw(), 8, 8, false, 0)],
        "valid immutable load",
    );
    check_constant_allocation_accepts(small_constant_address_cases(), "valid small-width");
    for (len, align, mutable, addend) in [
        (1, 8, true, 0),
        (16, 8, true, 1),
        (8, 0, true, 0),
        (8, 4, true, 0),
        (8, 24, true, 0),
        (8, 8192, true, 0),
        (8, 8, true, 8),
        (16, 8, true, -8),
    ] {
        check_refusals(
            constant_address_cases(len, align, mutable, addend),
            "invalid constant allocation",
        );
    }
    check_refusals(
        constant_address_cases(8, 8, false, 0)
            .into_iter()
            .skip(1)
            .collect(),
        "immutable write",
    );
}

pub(super) fn check_atomic_nonallocation_constant_addresses_are_checked() {
    check_refusals(
        nonallocation_constant_address_cases(),
        "non-allocation constant address",
    );
}

pub(super) fn check_atomic_address_pointees_are_checked() {
    check_refusals(address_cases(None), "missing pointee");
    check_refusals(address_cases(Some(U32)), "mismatched pointee");
    check_refusals(projected_address_cases(), "projected address");
    check_refusals(address_layout_cases(1, 8), "undersized address");
    check_refusals(address_layout_cases(8, 1), "underaligned address");
    check_refusals(integer_address_cases(), "integer address");
}

pub(super) fn check_atomic_value_layouts_are_checked() {
    check_refusals(value_layout_cases(1, 8), "undersized value");
    check_refusals(value_layout_cases(8, 1), "underaligned value");
    check_refusals(value_layout_cases(8, 16), "overaligned value");
}

#[test]
fn atomic_address_pointees_are_checked() {
    check_atomic_address_pointees_are_checked();
}

#[test]
fn atomic_value_layouts_are_checked() {
    check_atomic_value_layouts_are_checked();
}

#[test]
fn atomic_constant_allocations_are_checked() {
    check_atomic_constant_allocations_are_checked();
}

#[test]
fn atomic_nonallocation_constant_addresses_are_checked() {
    check_atomic_nonallocation_constant_addresses_are_checked();
}
