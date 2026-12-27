use super::*;

fn xadd_call(result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_xadd".to_owned(),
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
        locals: vec![result_layout, PTR, result_layout],
        arg_count: 2,
        blocks: vec![call, block(TerminatorKind::Return)],
    }
}

fn xadd_raw(triple: &str, result_layout: LayoutId, const_args: Vec<u128>) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(xadd_call(result_layout, const_args)),
        symbol: "atomicxadd".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layouts(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst xadd test")),
        body,
        abis: AbiRecords(vec![abi(
            vec![direct(PTR), direct(result_layout)],
            direct(result_layout),
        )]),
    }
}

fn xadd_record(
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(xadd_raw(triple, result_layout, const_args))
}

fn exact_xadd(
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    xadd_record(triple, result_layout, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn mutate_xadd_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xadd test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn mismatched_xadd_first_type_arg() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xadd_call(&mut raw)
    else {
        panic!("the xadd test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn mismatched_xadd_second_type_arg() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xadd_call(&mut raw)
    else {
        panic!("the xadd test starts with an intrinsic call")
    };
    type_args[1] = U32;
    raw
}

fn missing_xadd_type_arg() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xadd_call(&mut raw)
    else {
        panic!("the xadd test starts with an intrinsic call")
    };
    type_args.pop();
    raw
}

fn extra_xadd_type_arg() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xadd_call(&mut raw)
    else {
        panic!("the xadd test starts with an intrinsic call")
    };
    type_args.push(U64);
    raw
}

fn signed_amount_type_mismatch() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    raw.body.layouts.0.push(single(
        8,
        8,
        Repr::Scalar(Scalar::Int {
            bits: 64,
            signed: true,
        }),
        Fields::Primitive,
    ));
    let signed = LayoutId(7);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xadd_call(&mut raw)
    else {
        panic!("the xadd test starts with an intrinsic call")
    };
    type_args[1] = signed;
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xadd test body is a function")
    };
    code.locals[2] = signed;
    raw.abis.0[0].args[1].layout = signed;
    raw
}

fn mismatched_xadd_destination() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xadd test body is a function")
    };
    code.locals[0] = U32;
    raw.abis.0[0].ret.layout = U32;
    raw
}

fn mismatched_xadd_value() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xadd test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn integer_xadd_address() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xadd test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn missing_xadd_value() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_xadd_call(&mut raw) else {
        panic!("the xadd test starts with a call")
    };
    args.pop();
    raw
}

fn extra_xadd_argument() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_xadd_call(&mut raw) else {
        panic!("the xadd test starts with a call")
    };
    args.push(Operand::Copy(place(2)));
    raw
}

fn missing_xadd_target() -> RawInstance {
    let mut raw = xadd_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { target, .. } = mutate_xadd_call(&mut raw) else {
        panic!("the xadd test starts with a call")
    };
    *target = None;
    raw
}

fn aarch64_add_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_xadd_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    add_base: u32,
    width: u64,
) {
    let words = aarch64_add_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let add = words.iter().position(|word| word & 0xffe0_fc00 == add_base);
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(
            |load| add.is_some_and(|add| store.is_some_and(|store| load < add && add < store))
        ) && retry,
        "AArch64 {width}-bit SeqCst xadd is not a load-acquire/add/store-release exclusive retry loop: {text:02x?}"
    );
}

fn check_exact_xadd_widths_match_object_oracles() {
    let shapes = [
        (
            U8,
            vec![0xf0, 0x0f, 0xc0, 0x07],
            0x085f_fc00,
            0x0818_fc00,
            0x0b00_0000,
            8,
        ),
        (
            U16,
            vec![0xf0, 0x66, 0x0f, 0xc1, 0x07],
            0x485f_fc00,
            0x4818_fc00,
            0x0b00_0000,
            16,
        ),
        (
            U32,
            vec![0xf0, 0x0f, 0xc1, 0x07],
            0x885f_fc00,
            0x8818_fc00,
            0x0b00_0000,
            32,
        ),
        (
            U64,
            vec![0xf0, 0x48, 0x0f, 0xc1, 0x07],
            0xc85f_fc00,
            0xc818_fc00,
            0x8b00_0000,
            64,
        ),
    ];
    for (layout, x86_xadd, load_base, store_base, add_base, width) in shapes {
        let x86 = exact_xadd(X86_64_LINUX, layout).expect("x86 SeqCst xadd generation succeeds");
        let x86_text = text(&x86);
        assert!(
            contains(&x86_text, &x86_xadd),
            "x86 {width}-bit SeqCst xadd is not the pinned lock-xadd oracle: {x86_text:02x?}"
        );
        let aarch64 =
            exact_xadd(AARCH64_LINUX, layout).expect("AArch64 SeqCst xadd generation succeeds");
        assert_aarch64_xadd_loop(&text(&aarch64), load_base, store_base, add_base, width);
    }
}

fn check_non_exact_xadd_orderings_and_types_are_typed_refusals() {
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
            xadd_record(X86_64_LINUX, U64, const_args)
                .expect_err("a non-exact atomic xadd ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    for layout in [U128, PTR] {
        assert_eq!(
            exact_xadd(X86_64_LINUX, layout)
                .expect_err("an unsupported SeqCst atomic xadd type is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_malformed_xadd_shapes_are_typed_refusals() {
    for raw in [
        mismatched_xadd_first_type_arg(),
        mismatched_xadd_second_type_arg(),
        missing_xadd_type_arg(),
        extra_xadd_type_arg(),
        signed_amount_type_mismatch(),
        mismatched_xadd_destination(),
        mismatched_xadd_value(),
        integer_xadd_address(),
        missing_xadd_value(),
        extra_xadd_argument(),
        missing_xadd_target(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed xadd case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic xadd shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn exact_xadd_widths_match_object_oracles() {
    check_exact_xadd_widths_match_object_oracles();
}

#[test]
fn non_exact_xadd_orderings_and_types_are_typed_refusals() {
    check_non_exact_xadd_orderings_and_types_are_typed_refusals();
}

#[test]
fn malformed_xadd_shapes_are_typed_refusals() {
    check_malformed_xadd_shapes_are_typed_refusals();
}
