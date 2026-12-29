use super::*;

fn integer_rmw_call(intrinsic: &str, result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: intrinsic.to_owned(),
            type_args: vec![result_layout, result_layout],
            const_args,
        },
        args: vec![Operand::Copy(place(1)), Operand::Copy(place(2))],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    Code {
        abi: AbiId(0),
        locals: vec![
            result_layout,
            atomic_address_layout(result_layout),
            result_layout,
        ],
        arg_count: 2,
        blocks: vec![call, block(TerminatorKind::Return)],
    }
}

pub(super) fn integer_rmw_raw(
    intrinsic: &str,
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(integer_rmw_call(intrinsic, result_layout, const_args)),
        symbol: intrinsic.to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: pointee_corrected_layouts(result_layout),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::<Symbol>::new(),
        comp_dir: String::new(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(intrinsic.as_bytes())),
        body,
        abis: AbiRecords(vec![abi(
            vec![
                direct(atomic_address_layout(result_layout)),
                direct(result_layout),
            ],
            direct(result_layout),
        )]),
    }
}

pub(super) fn integer_rmw_record(
    intrinsic: &str,
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(integer_rmw_raw(
        intrinsic,
        triple,
        result_layout,
        const_args,
    ))
}

pub(super) fn exact_integer_rmw(
    intrinsic: &str,
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    integer_rmw_record(
        intrinsic,
        triple,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    )
}

fn mutate_integer_rmw_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the integer-RMW test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn call_type_args(raw: &mut RawInstance) -> &mut Vec<LayoutId> {
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_integer_rmw_call(raw)
    else {
        panic!("the integer-RMW test starts with an intrinsic call")
    };
    type_args
}

fn mismatched_first_type_arg(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_type_args(&mut raw)[0] = U32;
    raw
}

fn mismatched_second_type_arg(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_type_args(&mut raw)[1] = U32;
    raw
}

fn missing_type_arg(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_type_args(&mut raw).pop();
    raw
}

fn extra_type_arg(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_type_args(&mut raw).push(U64);
    raw
}

fn amount_type_mismatch(
    intrinsic: &str,
    result_layout: LayoutId,
    mismatch_layout: LayoutId,
) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_type_args(&mut raw)[1] = mismatch_layout;
    function_code(&mut raw).locals[2] = mismatch_layout;
    raw.abis.0[0].args[1].layout = mismatch_layout;
    raw
}

pub(super) fn signed_integer_rmw(intrinsic: &str) -> RawInstance {
    integer_rmw_raw(intrinsic, X86_64_LINUX, I64, vec![ATOMIC_ORDERING_SEQ_CST])
}

pub(super) fn unsigned_integer_rmw(intrinsic: &str) -> RawInstance {
    integer_rmw_raw(intrinsic, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn function_code(raw: &mut RawInstance) -> &mut Code {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the integer-RMW test body is a function")
    };
    code
}

fn mismatched_destination(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    function_code(&mut raw).locals[0] = U32;
    raw.abis.0[0].ret.layout = U32;
    raw
}

fn mismatched_value(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    function_code(&mut raw).locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn integer_address(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    function_code(&mut raw).locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn call_args(raw: &mut RawInstance) -> &mut Vec<Operand> {
    let TerminatorKind::Call { args, .. } = mutate_integer_rmw_call(raw) else {
        panic!("the integer-RMW test starts with a call")
    };
    args
}

fn missing_value(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_args(&mut raw).pop();
    raw
}

fn extra_argument(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    call_args(&mut raw).push(Operand::Copy(place(2)));
    raw
}

fn missing_target(intrinsic: &str, result_layout: LayoutId) -> RawInstance {
    let mut raw = integer_rmw_raw(
        intrinsic,
        X86_64_LINUX,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST],
    );
    let TerminatorKind::Call { target, .. } = mutate_integer_rmw_call(&mut raw) else {
        panic!("the integer-RMW test starts with a call")
    };
    *target = None;
    raw
}

fn malformed_shapes(intrinsic: &str, result_layout: LayoutId) -> Vec<RawInstance> {
    let mismatch_layout = if result_layout == I64 { U64 } else { I64 };
    vec![
        mismatched_first_type_arg(intrinsic, result_layout),
        mismatched_second_type_arg(intrinsic, result_layout),
        missing_type_arg(intrinsic, result_layout),
        extra_type_arg(intrinsic, result_layout),
        amount_type_mismatch(intrinsic, result_layout, mismatch_layout),
        mismatched_destination(intrinsic, result_layout),
        mismatched_value(intrinsic, result_layout),
        integer_address(intrinsic, result_layout),
        missing_value(intrinsic, result_layout),
        extra_argument(intrinsic, result_layout),
        missing_target(intrinsic, result_layout),
    ]
}

pub(super) fn check_exact_rmw_orderings_match_seqcst_object_oracle(intrinsic: &str) {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let seqcst = exact_integer_rmw(intrinsic, triple, U64)
            .expect("SeqCst atomic RMW generation succeeds");
        for ordering in [
            ATOMIC_ORDERING_RELAXED,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_ACQ_REL,
        ] {
            let weaker = integer_rmw_record(intrinsic, triple, U64, vec![ordering])
                .expect("valid atomic RMW ordering generation succeeds");
            assert_eq!(
                text(&weaker),
                text(&seqcst),
                "{triple} ordering {ordering} does not use the SeqCst atomic-RMW implementation"
            );
        }
    }
}

pub(super) fn check_invalid_ordering_bits_and_i128_are_typed_refusals(intrinsic: &str) {
    for const_args in [
        vec![4],
        vec![5],
        vec![6],
        vec![8],
        vec![u128::MAX],
        vec![],
        vec![ATOMIC_ORDERING_SEQ_CST, 0],
        vec![ATOMIC_ORDERING_SEQ_CST, 0, 0],
    ] {
        assert_eq!(
            integer_rmw_record(intrinsic, X86_64_LINUX, U64, const_args)
                .expect_err("an invalid atomic RMW ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    assert_eq!(
        exact_integer_rmw(intrinsic, X86_64_LINUX, U128)
            .expect_err("a u128 SeqCst atomic RMW is refused")
            .name(),
        "atomics"
    );
    let mut signed = integer_rmw_raw(intrinsic, X86_64_LINUX, U128, vec![ATOMIC_ORDERING_SEQ_CST]);
    signed.body.layouts.0[U128.0 as usize].repr = Repr::Scalar(Scalar::Int {
        bits: 128,
        signed: true,
    });
    assert_eq!(
        generate_raw(signed)
            .expect_err("an i128 SeqCst atomic RMW is refused")
            .name(),
        "atomics"
    );
}
pub(super) fn check_non_exact_orderings_and_types_are_typed_refusals(intrinsic: &str) {
    check_non_exact_orderings_and_types_are_typed_refusals_with_layout(intrinsic, U64);
}

pub(super) fn check_non_exact_orderings_and_types_are_typed_refusals_with_layout(
    intrinsic: &str,
    result_layout: LayoutId,
) {
    for const_args in [
        vec![0],
        vec![1],
        vec![2],
        vec![3],
        vec![4],
        vec![5],
        vec![6],
        vec![],
        vec![ATOMIC_ORDERING_SEQ_CST, 0],
        vec![ATOMIC_ORDERING_SEQ_CST, 0, 0],
    ] {
        assert_eq!(
            integer_rmw_record(intrinsic, X86_64_LINUX, result_layout, const_args)
                .expect_err("a non-exact atomic RMW ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    for layout in [U128, PTR] {
        if layout == PTR && matches!(intrinsic, "atomic_xadd" | "atomic_xsub") {
            continue;
        }
        assert_eq!(
            exact_integer_rmw(intrinsic, X86_64_LINUX, layout)
                .expect_err("an unsupported SeqCst atomic RMW type is refused")
                .name(),
            "atomics"
        );
    }
}
pub(super) fn check_malformed_shapes_are_typed_refusals(intrinsic: &str) {
    check_malformed_shapes_are_typed_refusals_with_layout(intrinsic, U64);
}
pub(super) fn check_malformed_shapes_are_typed_refusals_with_layout(
    intrinsic: &str,
    result_layout: LayoutId,
) {
    for (index, raw) in malformed_shapes(intrinsic, result_layout)
        .into_iter()
        .enumerate()
    {
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin).unwrap_or_else(|error| {
            panic!("malformed integer-RMW case {index} verifies: {error:?}")
        });
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic RMW shape is refused")
                .name(),
            "atomics"
        );
    }
}
