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

fn check_refusals(cases: Vec<RawInstance>, label: &str) {
    for (index, raw) in cases.into_iter().enumerate() {
        let error = generate_raw(raw).expect_err("a malformed atomic memory shape is refused");
        assert_eq!(error.name(), "atomics", "{label} case {index}");
    }
}

pub(super) fn check_atomic_address_pointees_are_checked() {
    check_refusals(address_cases(None), "missing pointee");
    check_refusals(address_cases(Some(U32)), "mismatched pointee");
}

pub(super) fn check_atomic_value_layouts_are_checked() {
    check_refusals(value_layout_cases(1, 8), "undersized value");
    check_refusals(value_layout_cases(8, 1), "underaligned value");
}

#[test]
fn atomic_address_pointees_are_checked() {
    check_atomic_address_pointees_are_checked();
}

#[test]
fn atomic_value_layouts_are_checked() {
    check_atomic_value_layouts_are_checked();
}
