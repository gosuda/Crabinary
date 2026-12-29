use super::*;

fn mutate_rmw_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the pointer-RMW test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn call_type_args(raw: &mut RawInstance) -> &mut Vec<LayoutId> {
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_rmw_call(raw)
    else {
        panic!("the pointer-RMW test starts with an intrinsic call")
    };
    type_args
}

fn function_code(raw: &mut RawInstance) -> &mut Code {
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the pointer-RMW test body is a function")
    };
    code
}

fn pointer_rmw_raw(intrinsic: &str, triple: &str, const_args: Vec<u128>) -> RawInstance {
    let mut raw = super::integer::integer_rmw_raw(intrinsic, triple, PTR, const_args);
    call_type_args(&mut raw)[1] = U64;
    function_code(&mut raw).locals[2] = U64;
    raw.abis.0[0].args[1].layout = U64;
    raw
}

fn exact_pointer_rmw(intrinsic: &str, triple: &str) -> RawInstance {
    pointer_rmw_raw(intrinsic, triple, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn check_exact_pointer_add_matches_integer_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let pointer = generate_raw(exact_pointer_rmw("atomic_xadd", triple))
            .expect("pointer SeqCst xadd generation succeeds");
        let integer = super::integer::exact_integer_rmw("atomic_xadd", triple, U64)
            .expect("integer SeqCst xadd generation succeeds");
        assert_eq!(
            text(&pointer),
            text(&integer),
            "pointer xadd does not use the proven 64-bit integer add refinement"
        );
    }
}

fn assert_pointer_rmw_orderings_match_integer(intrinsic: &str, triple: &str) {
    for ordering in [
        ATOMIC_ORDERING_RELAXED,
        ATOMIC_ORDERING_ACQUIRE,
        ATOMIC_ORDERING_RELEASE,
        ATOMIC_ORDERING_ACQ_REL,
    ] {
        let pointer = generate_raw(pointer_rmw_raw(intrinsic, triple, vec![ordering]))
            .expect("pointer atomic arithmetic ordering generation succeeds");
        let integer = super::integer::integer_rmw_record(intrinsic, triple, U64, vec![ordering])
            .expect("integer atomic arithmetic ordering generation succeeds");
        assert_eq!(
            text(&pointer),
            text(&integer),
            "pointer {intrinsic} ordering {ordering} does not use the proven integer refinement"
        );
    }
}

fn check_exact_pointer_arithmetic_orderings_match_integer_object_oracle() {
    for intrinsic in ["atomic_xadd", "atomic_xsub"] {
        for triple in [X86_64_LINUX, AARCH64_LINUX] {
            assert_pointer_rmw_orderings_match_integer(intrinsic, triple);
        }
    }
}

fn check_exact_pointer_sub_matches_integer_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let pointer = generate_raw(exact_pointer_rmw("atomic_xsub", triple))
            .expect("pointer SeqCst xsub generation succeeds");
        let integer = super::integer::exact_integer_rmw("atomic_xsub", triple, U64)
            .expect("integer SeqCst xsub generation succeeds");
        assert_eq!(
            text(&pointer),
            text(&integer),
            "pointer xsub does not use the proven 64-bit integer sub refinement"
        );
    }
}

fn check_exact_pointer_bitwise_orderings_match_integer_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        assert_pointer_rmw_orderings_match_integer("atomic_and", triple);
        assert_pointer_rmw_orderings_match_integer("atomic_or", triple);
        assert_pointer_rmw_orderings_match_integer("atomic_xor", triple);
    }
}

fn check_exact_pointer_bitwise_matches_integer_object_oracle() {
    for intrinsic in ["atomic_and", "atomic_or", "atomic_xor"] {
        for triple in [X86_64_LINUX, AARCH64_LINUX] {
            let pointer = generate_raw(exact_pointer_rmw(intrinsic, triple))
                .expect("pointer SeqCst bitwise generation succeeds");
            let integer = super::integer::exact_integer_rmw(intrinsic, triple, U64)
                .expect("integer SeqCst bitwise generation succeeds");
            assert_eq!(
                text(&pointer),
                text(&integer),
                "pointer {intrinsic} does not use the proven 64-bit integer refinement"
            );
        }
    }
}

fn mutated_pointer_rmw(intrinsic: &str, mutate: impl FnOnce(&mut RawInstance)) -> RawInstance {
    let mut raw = exact_pointer_rmw(intrinsic, X86_64_LINUX);
    mutate(&mut raw);
    raw
}

fn malformed_pointer_rmw_shapes(intrinsic: &str) -> Vec<RawInstance> {
    let wrong_amount_type = mutated_pointer_rmw(intrinsic, |raw| {
        call_type_args(raw)[1] = I64;
        function_code(raw).locals[2] = I64;
        raw.abis.0[0].args[1].layout = I64;
    });
    let pointer_amount = mutated_pointer_rmw(intrinsic, |raw| {
        call_type_args(raw)[1] = PTR;
        function_code(raw).locals[2] = PTR;
        raw.abis.0[0].args[1].layout = PTR;
    });
    let narrow_amount = mutated_pointer_rmw(intrinsic, |raw| {
        call_type_args(raw)[1] = U32;
        function_code(raw).locals[2] = U32;
        raw.abis.0[0].args[1].layout = U32;
    });
    let signed_amount_operand = mutated_pointer_rmw(intrinsic, |raw| {
        function_code(raw).locals[2] = I64;
        raw.abis.0[0].args[1].layout = I64;
    });
    let signed_result = mutated_pointer_rmw(intrinsic, |raw| {
        call_type_args(raw)[0] = I64;
        function_code(raw).locals[0] = I64;
        raw.abis.0[0].ret.layout = I64;
        function_code(raw).locals[1] = PTR;
        raw.abis.0[0].args[0].layout = PTR;
        raw.body.layouts.0[PTR.0 as usize].pointee = Some(I64);
    });
    let narrow_pointer_layout = mutated_pointer_rmw(intrinsic, |raw| {
        raw.body.layouts.0[PTR.0 as usize].size = 4;
        raw.body.layouts.0[PTR.0 as usize].align = 4;
    });
    let narrow_amount_layout = mutated_pointer_rmw(intrinsic, |raw| {
        raw.body.layouts.0[U64.0 as usize].size = 4;
        raw.body.layouts.0[U64.0 as usize].align = 4;
    });
    let mismatched_destination = mutated_pointer_rmw(intrinsic, |raw| {
        function_code(raw).locals[0] = U64;
        raw.abis.0[0].ret.layout = U64;
    });
    let integer_address = mutated_pointer_rmw(intrinsic, |raw| {
        function_code(raw).locals[1] = U64;
        raw.abis.0[0].args[0].layout = U64;
    });
    let missing_type_arg = mutated_pointer_rmw(intrinsic, |raw| {
        call_type_args(raw).pop();
    });
    let extra_type_arg = mutated_pointer_rmw(intrinsic, |raw| {
        call_type_args(raw).push(U64);
    });
    let missing_target = mutated_pointer_rmw(intrinsic, |raw| {
        let TerminatorKind::Call { target, .. } = mutate_rmw_call(raw) else {
            panic!("the pointer-RMW test starts with a call")
        };
        *target = None;
    });
    vec![
        wrong_amount_type,
        pointer_amount,
        narrow_amount,
        signed_amount_operand,
        signed_result,
        narrow_pointer_layout,
        narrow_amount_layout,
        mismatched_destination,
        integer_address,
        missing_type_arg,
        extra_type_arg,
        missing_target,
    ]
}

fn malformed_pointer_error(raw: RawInstance, index: usize) -> String {
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin)
        .unwrap_or_else(|error| panic!("malformed pointer-RMW case {index} verifies: {error:?}"));
    generate(body, abis, options())
        .expect_err("a malformed pointer atomic RMW shape is refused")
        .name()
        .to_owned()
}

fn check_malformed_pointer_rmw_shapes_are_typed_refusals() {
    for intrinsic in [
        "atomic_xadd",
        "atomic_xsub",
        "atomic_and",
        "atomic_or",
        "atomic_xor",
    ] {
        for (index, raw) in malformed_pointer_rmw_shapes(intrinsic)
            .into_iter()
            .enumerate()
        {
            assert_eq!(malformed_pointer_error(raw, index), "atomics");
        }
    }
}

fn check_unsupported_pointer_rmw_shapes_are_typed_refusals() {
    for intrinsic in [
        "atomic_nand",
        "atomic_umax",
        "atomic_umin",
        "atomic_max",
        "atomic_min",
    ] {
        assert_eq!(
            generate_raw(exact_pointer_rmw(intrinsic, X86_64_LINUX))
                .expect_err("an unsupported pointer atomic RMW shape is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_non_exact_pointer_rmw_orderings_are_typed_refusals() {
    for intrinsic in [
        "atomic_xadd",
        "atomic_xsub",
        "atomic_and",
        "atomic_or",
        "atomic_xor",
    ] {
        let mut orderings = vec![vec![4], vec![5], vec![6], vec![8], vec![u128::MAX]];
        if !matches!(
            intrinsic,
            "atomic_xadd" | "atomic_xsub" | "atomic_and" | "atomic_or" | "atomic_xor"
        ) {
            orderings.splice(0..0, [vec![0], vec![1], vec![2], vec![3]]);
        }
        orderings.extend([vec![], vec![ATOMIC_ORDERING_SEQ_CST, 0]]);
        for const_args in orderings {
            let raw = pointer_rmw_raw(intrinsic, X86_64_LINUX, const_args);
            assert_eq!(
                generate_raw(raw)
                    .expect_err("a non-exact pointer atomic RMW ordering is refused")
                    .name(),
                "atomics"
            );
        }
    }
}

#[test]
fn exact_pointer_xadd_matches_integer_object_oracle() {
    check_exact_pointer_add_matches_integer_object_oracle();
}

#[test]
fn exact_pointer_arithmetic_orderings_match_integer_object_oracle() {
    check_exact_pointer_arithmetic_orderings_match_integer_object_oracle();
}

#[test]
fn exact_pointer_xsub_matches_integer_object_oracle() {
    check_exact_pointer_sub_matches_integer_object_oracle();
}

#[test]
fn exact_pointer_bitwise_orderings_match_integer_object_oracle() {
    check_exact_pointer_bitwise_orderings_match_integer_object_oracle();
}

#[test]
fn exact_pointer_bitwise_matches_integer_object_oracle() {
    check_exact_pointer_bitwise_matches_integer_object_oracle();
}

#[test]
fn malformed_pointer_rmw_shapes_are_typed_refusals() {
    check_malformed_pointer_rmw_shapes_are_typed_refusals();
}

#[test]
fn unsupported_pointer_rmw_shapes_are_typed_refusals() {
    check_unsupported_pointer_rmw_shapes_are_typed_refusals();
}

#[test]
fn non_exact_pointer_rmw_orderings_are_typed_refusals() {
    check_non_exact_pointer_rmw_orderings_are_typed_refusals();
}
