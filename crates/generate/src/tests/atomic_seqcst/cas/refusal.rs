use super::super::*;
use super::harness::{self, PTR_PTR};

fn mismatched_cas_type_arg() -> RawInstance {
    let mut raw = harness::exact_raw();
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = harness::mutate_cas_call(&mut raw)
    else {
        panic!("the cas test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn integer_cas_address() -> RawInstance {
    let mut raw = harness::exact_raw();
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw.body.layouts.0[U64.0 as usize].pointee = Some(U64);
    raw
}

fn undersized_cas_value_layout() -> RawInstance {
    let mut raw = harness::exact_raw();
    raw.body.layouts.0[U64.0 as usize].size = 1;
    raw
}

fn underaligned_cas_value_layout() -> RawInstance {
    let mut raw = harness::exact_raw();
    raw.body.layouts.0[U64.0 as usize].align = 1;
    raw
}

fn misaligned_cas_address(mut raw: RawInstance, layout: LayoutId, align: u64) -> RawInstance {
    raw.body.layouts.0[layout.0 as usize].align = align;
    raw
}

fn mismatched_cas_expected() -> RawInstance {
    let mut raw = harness::exact_raw();
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn mismatched_cas_replacement() -> RawInstance {
    let mut raw = harness::exact_raw();
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[3] = U32;
    raw.abis.0[0].args[2].layout = U32;
    raw
}

fn mismatched_cas_destination() -> RawInstance {
    let mut raw = harness::exact_raw();
    let Repr::ScalarPair(_, second) = &mut raw.body.layouts.0[harness::U64_PAIR.0 as usize].repr
    else {
        panic!("the cas destination layout is a scalar pair")
    };
    *second = Scalar::Int {
        bits: 8,
        signed: true,
    };
    raw
}

fn wrong_pair_cas_destination() -> RawInstance {
    harness::cas_raw(
        X86_64_LINUX,
        U32,
        harness::U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    )
}

fn mismatched_cas_pair_first() -> RawInstance {
    let mut raw = harness::exact_raw();
    let Repr::ScalarPair(first, _) = &mut raw.body.layouts.0[harness::U64_PAIR.0 as usize].repr
    else {
        panic!("the cas destination layout is a scalar pair")
    };
    *first = Scalar::Int {
        bits: 32,
        signed: false,
    };
    raw
}

fn undersized_cas_destination() -> RawInstance {
    let mut raw = harness::exact_raw();
    raw.body.layouts.0[harness::U64_PAIR.0 as usize].size = 8;
    raw
}

fn misplaced_cas_destination() -> RawInstance {
    let mut raw = harness::exact_raw();
    let Fields::Offsets(fields) = &mut raw.body.layouts.0[harness::U64_PAIR.0 as usize].fields
    else {
        panic!("the cas destination layout has field offsets")
    };
    fields[1].offset = 0;
    raw
}

fn primitive_pair_cas_destination() -> RawInstance {
    let mut raw = harness::exact_raw();
    raw.body.layouts.0[harness::U64_PAIR.0 as usize].fields = Fields::Primitive;
    raw
}

fn projected_cas_destination() -> RawInstance {
    let mut raw = harness::exact_raw();
    let parent_layout =
        LayoutId(u32::try_from(raw.body.layouts.0.len()).expect("the cas layout count fits u32"));
    raw.body.layouts.0.push(Layout {
        size: 1,
        align: 8,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Offsets(vec![instance::layout::Field {
            offset: 0,
            layout: harness::U64_PAIR,
        }]),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    });
    let mut raw = scratch_destination(raw, parent_layout);
    let TerminatorKind::Call { destination, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    destination.projection.push(instance::mir::Projection {
        kind: instance::mir::ProjectionKind::Field(0),
        layout: harness::U64_PAIR,
    });
    raw
}

fn mismatched_cas_pointee() -> RawInstance {
    let mut raw = harness::exact_raw();
    raw.body.layouts.0[PTR.0 as usize].pointee = Some(U32);
    raw
}

fn undersized_forced_cas_pointer_layout() -> RawInstance {
    let mut raw = harness::exact_raw();
    raw.body.layouts.0[PTR.0 as usize].size = 1;
    let pointer_pointer =
        LayoutId(u32::try_from(raw.body.layouts.0.len()).expect("the cas layout count fits u32"));
    let mut pointer_pointer_layout = raw.body.layouts.0[PTR.0 as usize].clone();
    pointer_pointer_layout.size = 8;
    pointer_pointer_layout.pointee = Some(PTR);
    raw.body.layouts.0.push(pointer_pointer_layout);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals.push(pointer_pointer);
    code.blocks[0].statements.push(instance::mir::Statement {
        loc: crate::tests::LOC,
        kind: instance::mir::StatementKind::Assign {
            place: place(4),
            value: instance::mir::Rvalue::AddressOf(place(1)),
        },
    });
    raw
}

fn projected_cas_operand(operand_index: usize, field_layout: LayoutId) -> RawInstance {
    let mut raw = harness::exact_raw();
    let parent_layout =
        LayoutId(u32::try_from(raw.body.layouts.0.len()).expect("the cas layout count fits u32"));
    raw.body.layouts.0.push(Layout {
        size: 1,
        align: 8,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Offsets(vec![instance::layout::Field {
            offset: 8,
            layout: field_layout,
        }]),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    });
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals.push(parent_layout);
    let mut projected = place(4);
    projected.projection.push(instance::mir::Projection {
        kind: instance::mir::ProjectionKind::Field(0),
        layout: field_layout,
    });
    let TerminatorKind::Call { args, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    args[operand_index] = Operand::Copy(projected);
    raw
}

fn missing_cas_target() -> RawInstance {
    let mut raw = harness::exact_raw();
    let TerminatorKind::Call { target, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    *target = None;
    raw
}

fn unwinding_cas() -> RawInstance {
    let mut raw = harness::exact_raw();
    let TerminatorKind::Call { unwind, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    *unwind = UnwindAction::Cleanup(BlockId(1));
    raw
}

fn missing_cas_argument() -> RawInstance {
    let mut raw = harness::exact_raw();
    let TerminatorKind::Call { args, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    args.pop();
    raw
}

fn extra_cas_argument() -> RawInstance {
    let mut raw = harness::exact_raw();
    let TerminatorKind::Call { args, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    args.push(Operand::Copy(place(3)));
    raw
}

fn scratch_destination(mut raw: RawInstance, scratch_layout: LayoutId) -> RawInstance {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[0] = UNIT;
    code.locals.push(scratch_layout);
    let TerminatorKind::Call { destination, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    *destination = place(4);
    raw.abis.0[0].ret = ArgAbi {
        layout: UNIT,
        mode: PassMode::Ignore,
    };
    raw
}

fn unsupported_type_raw(
    value_layout: LayoutId,
    first_layout: LayoutId,
    first_scalar: Scalar,
    width: u64,
) -> RawInstance {
    let mut raw = harness::cas_raw(
        X86_64_LINUX,
        value_layout,
        harness::U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    );
    let pair_layout =
        LayoutId(u32::try_from(raw.body.layouts.0.len()).expect("the cas layout count fits u32"));
    raw.body
        .layouts
        .0
        .push(harness::pair_layout_for(width, first_layout, first_scalar));
    for argument in raw.abis.0[0].args.iter_mut().skip(1) {
        argument.mode = PassMode::Ignore;
    }
    scratch_destination(raw, pair_layout)
}

fn unsupported_cas_type_cases() -> [RawInstance; 2] {
    [
        unsupported_type_raw(
            U128,
            U128,
            Scalar::Int {
                bits: 128,
                signed: false,
            },
            16,
        ),
        unsupported_type_raw(
            UNIT,
            U128,
            Scalar::Int {
                bits: 128,
                signed: false,
            },
            16,
        ),
    ]
}

pub(super) fn check_non_exact_cas_orderings_are_typed_refusals() {
    for const_args in [
        vec![0, ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, 0],
        vec![4, 4],
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST, 0],
    ] {
        assert_eq!(
            harness::cas_record(X86_64_LINUX, U64, harness::U64_PAIR, const_args)
                .expect_err("a non-exact strong CAS ordering shape is refused")
                .name(),
            "atomics"
        );
    }
}

pub(super) fn check_malformed_cas_shapes_are_typed_refusals() {
    for raw in [
        mismatched_cas_type_arg(),
        integer_cas_address(),
        undersized_cas_value_layout(),
        underaligned_cas_value_layout(),
        misaligned_cas_address(harness::exact_raw(), PTR, 1),
        misaligned_cas_address(harness::exact_raw(), PTR, 16),
        misaligned_cas_address(harness::exact_pointer_raw(X86_64_LINUX), PTR_PTR, 1),
        misaligned_cas_address(harness::exact_pointer_raw(X86_64_LINUX), PTR_PTR, 16),
        mismatched_cas_expected(),
        mismatched_cas_replacement(),
        mismatched_cas_destination(),
        wrong_pair_cas_destination(),
        mismatched_cas_pair_first(),
        undersized_cas_destination(),
        misplaced_cas_destination(),
        primitive_pair_cas_destination(),
        projected_cas_destination(),
        mismatched_cas_pointee(),
        undersized_forced_cas_pointer_layout(),
        projected_cas_operand(0, PTR),
        projected_cas_operand(1, U64),
        projected_cas_operand(2, U64),
        missing_cas_target(),
        missing_cas_argument(),
        extra_cas_argument(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed cas case {index} verifies: {error:?}"));
        let error = generate(body, abis, options())
            .expect_err("a malformed CAS intrinsic shape is refused");
        assert_eq!(error.name(), "atomics", "malformed cas case {index}");
    }
}

pub(super) fn check_unsupported_cas_types_are_typed_refusals() {
    for (index, raw) in unsupported_cas_type_cases().into_iter().enumerate() {
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin).unwrap_or_else(|error| {
            panic!("unsupported cas type case {index} verifies: {error:?}")
        });
        assert_eq!(
            generate(body, abis, options())
                .expect_err("an unsupported CAS type is refused")
                .name(),
            "atomics",
            "unsupported cas type case {index}"
        );
    }
}

pub(super) fn check_unwinding_cas_is_a_typed_refusal() {
    let raw = unwinding_cas();
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the unwinding cas instance verifies");
    assert_eq!(
        generate(body, abis, options())
            .expect_err("an unwinding CAS is refused")
            .name(),
        "unwind"
    );
}
