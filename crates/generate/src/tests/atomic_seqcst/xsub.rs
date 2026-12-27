use super::*;

fn xsub_call(result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_xsub".to_owned(),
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

fn xsub_raw(triple: &str, result_layout: LayoutId, const_args: Vec<u128>) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(xsub_call(result_layout, const_args)),
        symbol: "atomicxsub".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst xsub test")),
        body,
        abis: AbiRecords(vec![abi(
            vec![direct(PTR), direct(result_layout)],
            direct(result_layout),
        )]),
    }
}

fn xsub_record(
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(xsub_raw(triple, result_layout, const_args))
}

fn exact_xsub(
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    xsub_record(triple, result_layout, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn mutate_xsub_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xsub test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn mismatched_xsub_first_type_arg() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xsub_call(&mut raw)
    else {
        panic!("the xsub test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn mismatched_xsub_second_type_arg() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xsub_call(&mut raw)
    else {
        panic!("the xsub test starts with an intrinsic call")
    };
    type_args[1] = U32;
    raw
}

fn missing_xsub_type_arg() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xsub_call(&mut raw)
    else {
        panic!("the xsub test starts with an intrinsic call")
    };
    type_args.pop();
    raw
}

fn extra_xsub_type_arg() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xsub_call(&mut raw)
    else {
        panic!("the xsub test starts with an intrinsic call")
    };
    type_args.push(U64);
    raw
}

fn signed_amount_type_mismatch() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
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
    } = mutate_xsub_call(&mut raw)
    else {
        panic!("the xsub test starts with an intrinsic call")
    };
    type_args[1] = signed;
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xsub test body is a function")
    };
    code.locals[2] = signed;
    raw.abis.0[0].args[1].layout = signed;
    raw
}

fn mismatched_xsub_destination() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xsub test body is a function")
    };
    code.locals[0] = U32;
    raw.abis.0[0].ret.layout = U32;
    raw
}

fn mismatched_xsub_value() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xsub test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn integer_xsub_address() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xsub test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn missing_xsub_value() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_xsub_call(&mut raw) else {
        panic!("the xsub test starts with a call")
    };
    args.pop();
    raw
}

fn extra_xsub_argument() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_xsub_call(&mut raw) else {
        panic!("the xsub test starts with a call")
    };
    args.push(Operand::Copy(place(2)));
    raw
}

fn missing_xsub_target() -> RawInstance {
    let mut raw = xsub_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { target, .. } = mutate_xsub_call(&mut raw) else {
        panic!("the xsub test starts with a call")
    };
    *target = None;
    raw
}

fn aarch64_sub_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_xsub_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    sub_base: u32,
    width: u64,
) {
    let words = aarch64_sub_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let sub = words.iter().position(|word| word & 0xffe0_fc00 == sub_base);
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(
            |load| sub.is_some_and(|sub| store.is_some_and(|store| load < sub && sub < store))
        ) && retry,
        "AArch64 {width}-bit SeqCst xsub is not a load-acquire/sub/store-release exclusive retry loop: {text:02x?}"
    );
}

fn assert_x86_negated_xadd(text: &[u8], sequence: &[u8], width: u64) {
    let position = text
        .windows(sequence.len())
        .position(|window| window == sequence)
        .unwrap_or_else(|| {
            panic!("x86 {width}-bit SeqCst xsub has no pinned lock-xadd bytes: {text:02x?}")
        });
    let prefix = &text[position.saturating_sub(12)..position];
    let negated = match width {
        8 => prefix
            .windows(2)
            .any(|window| window[0] == 0xf6 && window[1] & 0xf8 == 0xd8),
        16 => prefix
            .windows(3)
            .any(|window| window[0] == 0x66 && window[1] == 0xf7 && window[2] & 0xf8 == 0xd8),
        32 => prefix
            .windows(2)
            .any(|window| window[0] == 0xf7 && window[1] & 0xf8 == 0xd8),
        64 => prefix.windows(3).any(|window| {
            (window[0] == 0x48 || window[0] == 0x49)
                && window[1] == 0xf7
                && window[2] & 0xf8 == 0xd8
        }),
        _ => unreachable!("the xsub widths are 8, 16, 32, or 64 bits"),
    };
    assert!(
        negated,
        "x86 {width}-bit SeqCst xsub has no width-correct neg before its lock xadd: {text:02x?}"
    );
}

fn check_exact_xsub_widths_match_object_oracles() {
    let shapes = [
        (
            U8,
            vec![0xf0, 0x0f, 0xc0, 0x07],
            0x085f_fc00,
            0x0818_fc00,
            0x4b00_0000,
            8,
        ),
        (
            U16,
            vec![0xf0, 0x66, 0x0f, 0xc1, 0x07],
            0x485f_fc00,
            0x4818_fc00,
            0x4b00_0000,
            16,
        ),
        (
            U32,
            vec![0xf0, 0x0f, 0xc1, 0x07],
            0x885f_fc00,
            0x8818_fc00,
            0x4b00_0000,
            32,
        ),
        (
            U64,
            vec![0xf0, 0x48, 0x0f, 0xc1, 0x07],
            0xc85f_fc00,
            0xc818_fc00,
            0xcb00_0000,
            64,
        ),
    ];
    for (layout, x86_xsub, load_base, store_base, sub_base, width) in shapes {
        let x86 = exact_xsub(X86_64_LINUX, layout).expect("x86 SeqCst xsub generation succeeds");
        let x86_text = text(&x86);
        assert_x86_negated_xadd(&x86_text, &x86_xsub, width);
        let aarch64 =
            exact_xsub(AARCH64_LINUX, layout).expect("AArch64 SeqCst xsub generation succeeds");
        assert_aarch64_xsub_loop(&text(&aarch64), load_base, store_base, sub_base, width);
    }
}

fn check_non_exact_xsub_orderings_and_types_are_typed_refusals() {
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
            xsub_record(X86_64_LINUX, U64, const_args)
                .expect_err("a non-exact atomic xsub ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    for layout in [U128, PTR] {
        assert_eq!(
            exact_xsub(X86_64_LINUX, layout)
                .expect_err("an unsupported SeqCst atomic xsub type is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_malformed_xsub_shapes_are_typed_refusals() {
    for raw in [
        mismatched_xsub_first_type_arg(),
        mismatched_xsub_second_type_arg(),
        missing_xsub_type_arg(),
        extra_xsub_type_arg(),
        signed_amount_type_mismatch(),
        mismatched_xsub_destination(),
        mismatched_xsub_value(),
        integer_xsub_address(),
        missing_xsub_value(),
        extra_xsub_argument(),
        missing_xsub_target(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed xsub case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic xsub shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn exact_xsub_widths_match_object_oracles() {
    check_exact_xsub_widths_match_object_oracles();
}

#[test]
fn non_exact_xsub_orderings_and_types_are_typed_refusals() {
    check_non_exact_xsub_orderings_and_types_are_typed_refusals();
}

#[test]
fn malformed_xsub_shapes_are_typed_refusals() {
    check_malformed_xsub_shapes_are_typed_refusals();
}
