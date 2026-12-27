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
