use super::super::*;
use super::harness;

fn undersized_pointer_cas_value_layout() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    raw.body.layouts.0[PTR.0 as usize].size = 1;
    raw
}

fn oversized_pointer_cas_value_layout() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    raw.body.layouts.0[PTR.0 as usize].size = 16;
    raw
}

fn underaligned_pointer_cas_value_layout() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    raw.body.layouts.0[PTR.0 as usize].align = 1;
    raw
}

fn mismatched_pointer_cas_expected() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the pointer cas test body is a function")
    };
    code.locals[2] = U64;
    raw.abis.0[0].args[1].layout = U64;
    raw
}

fn mismatched_pointer_cas_replacement() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the pointer cas test body is a function")
    };
    code.locals[3] = U64;
    raw.abis.0[0].args[2].layout = U64;
    raw
}

fn mismatched_pointer_cas_expected_pointee() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the pointer cas test body is a function")
    };
    code.locals[2] = harness::PTR_PTR;
    raw.abis.0[0].args[1].layout = harness::PTR_PTR;
    raw
}

fn mismatched_pointer_cas_replacement_pointee() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the pointer cas test body is a function")
    };
    code.locals[3] = harness::PTR_PTR;
    raw.abis.0[0].args[2].layout = harness::PTR_PTR;
    raw
}

fn mismatched_pointer_cas_pair_first() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    let Fields::Offsets(fields) = &mut raw.body.layouts.0[harness::PTR_PAIR.0 as usize].fields
    else {
        panic!("the pointer cas destination layout has field offsets")
    };
    fields[0].layout = U64;
    raw
}

fn missing_pointer_cas_pointee() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    raw.body.layouts.0[harness::PTR_PTR.0 as usize].pointee = None;
    raw
}

fn mismatched_pointer_cas_pointee() -> RawInstance {
    let mut raw = harness::exact_pointer_raw(X86_64_LINUX);
    raw.body.layouts.0[harness::PTR_PTR.0 as usize].pointee = Some(U64);
    raw
}

pub(super) fn check_malformed_pointer_cas_shapes_are_typed_refusals() {
    for raw in [
        undersized_pointer_cas_value_layout(),
        oversized_pointer_cas_value_layout(),
        underaligned_pointer_cas_value_layout(),
        mismatched_pointer_cas_expected(),
        mismatched_pointer_cas_replacement(),
        mismatched_pointer_cas_expected_pointee(),
        mismatched_pointer_cas_replacement_pointee(),
        mismatched_pointer_cas_pair_first(),
        missing_pointer_cas_pointee(),
        mismatched_pointer_cas_pointee(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin).unwrap_or_else(|error| {
            panic!("malformed pointer cas case {index} verifies: {error:?}")
        });
        let error = generate(body, abis, options())
            .expect_err("a malformed pointer CAS intrinsic shape is refused");
        assert_eq!(
            error.name(),
            "atomics",
            "malformed pointer cas case {index}"
        );
    }
}
