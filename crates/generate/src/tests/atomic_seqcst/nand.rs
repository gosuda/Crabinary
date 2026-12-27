use super::*;

fn nand_call(result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_nand".to_owned(),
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

fn nand_raw(triple: &str, result_layout: LayoutId, const_args: Vec<u128>) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(nand_call(result_layout, const_args)),
        symbol: "atomicnand".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst nand test")),
        body,
        abis: AbiRecords(vec![abi(
            vec![direct(PTR), direct(result_layout)],
            direct(result_layout),
        )]),
    }
}

fn nand_record(
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(nand_raw(triple, result_layout, const_args))
}

fn exact_nand(
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    nand_record(triple, result_layout, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn mutate_nand_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the nand test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn mismatched_nand_first_type_arg() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_nand_call(&mut raw)
    else {
        panic!("the nand test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn mismatched_nand_second_type_arg() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_nand_call(&mut raw)
    else {
        panic!("the nand test starts with an intrinsic call")
    };
    type_args[1] = U32;
    raw
}

fn missing_nand_type_arg() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_nand_call(&mut raw)
    else {
        panic!("the nand test starts with an intrinsic call")
    };
    type_args.pop();
    raw
}

fn extra_nand_type_arg() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_nand_call(&mut raw)
    else {
        panic!("the nand test starts with an intrinsic call")
    };
    type_args.push(U64);
    raw
}

fn signed_amount_type_mismatch() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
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
    } = mutate_nand_call(&mut raw)
    else {
        panic!("the nand test starts with an intrinsic call")
    };
    type_args[1] = signed;
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the nand test body is a function")
    };
    code.locals[2] = signed;
    raw.abis.0[0].args[1].layout = signed;
    raw
}

fn mismatched_nand_destination() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the nand test body is a function")
    };
    code.locals[0] = U32;
    raw.abis.0[0].ret.layout = U32;
    raw
}

fn mismatched_nand_value() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the nand test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn integer_nand_address() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the nand test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn missing_nand_value() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_nand_call(&mut raw) else {
        panic!("the nand test starts with a call")
    };
    args.pop();
    raw
}

fn extra_nand_argument() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_nand_call(&mut raw) else {
        panic!("the nand test starts with a call")
    };
    args.push(Operand::Copy(place(2)));
    raw
}

fn missing_nand_target() -> RawInstance {
    let mut raw = nand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { target, .. } = mutate_nand_call(&mut raw) else {
        panic!("the nand test starts with a call")
    };
    *target = None;
    raw
}

fn aarch64_nand_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_nand_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    and_base: u32,
    not_base: u32,
    width: u64,
) {
    let words = aarch64_nand_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let position_between = |low: usize, high: usize, base: u32| {
        words[low + 1..high]
            .iter()
            .position(|word| word & 0xffe0_fc00 == base)
    };
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(|load| {
            store.is_some_and(|store| {
                load < store
                    && position_between(load, store, and_base).is_some_and(|and| {
                        position_between(load, store, not_base).is_some_and(|not| and < not)
                    })
            })
        }) && retry,
        "AArch64 {width}-bit SeqCst atomic-nand is not a load-acquire/and-not/store-release exclusive retry loop: {text:02x?}"
    );
}

fn wide_rex(byte: u8) -> bool {
    (0x48..=0x4f).contains(&byte) && byte & 8 == 8
}

fn assert_x86_nand_loop(text: &[u8], width: u64) {
    let position = super::x86::cmpxchg_position(text, width).unwrap_or_else(|| {
        panic!("x86 {width}-bit SeqCst atomic-nand has no width-correct lock cmpxchg: {text:02x?}")
    });
    let before = &text[position.saturating_sub(16)..position];
    let and = before
        .windows(3)
        .enumerate()
        .find_map(|(index, window)| (wide_rex(window[0]) && window[1] == 0x23).then_some(index));
    let not = before.windows(3).enumerate().find_map(|(index, window)| {
        (wide_rex(window[0])
            && window[1] == 0xf7
            && window[2] >> 6 == 3
            && window[2] & 0x38 == 0x10)
            .then_some(index)
    });
    let ordered = and.is_some_and(|and| not.is_some_and(|not| and < not));
    assert!(
        ordered && super::x86::retry_after(text, position),
        "x86 {width}-bit SeqCst atomic-nand is not a wide-and-not lock-cmpxchg retry loop: {text:02x?}"
    );
}

fn check_exact_nand_widths_match_object_oracles() {
    let shapes = [
        (U8, 0x085f_fc00, 0x0818_fc00, 0x0a00_0000, 0x2a20_0000, 8),
        (U16, 0x485f_fc00, 0x4818_fc00, 0x0a00_0000, 0x2a20_0000, 16),
        (U32, 0x885f_fc00, 0x8818_fc00, 0x0a00_0000, 0x2a20_0000, 32),
        (U64, 0xc85f_fc00, 0xc818_fc00, 0x8a00_0000, 0xaa20_0000, 64),
    ];
    for (layout, load_base, store_base, and_base, not_base, width) in shapes {
        let x86 = exact_nand(X86_64_LINUX, layout).expect("x86 SeqCst nand generation succeeds");
        assert_x86_nand_loop(&text(&x86), width);
        let aarch64 =
            exact_nand(AARCH64_LINUX, layout).expect("AArch64 SeqCst nand generation succeeds");
        assert_aarch64_nand_loop(
            &text(&aarch64),
            load_base,
            store_base,
            and_base,
            not_base,
            width,
        );
    }
}

fn check_non_exact_nand_orderings_and_types_are_typed_refusals() {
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
            nand_record(X86_64_LINUX, U64, const_args)
                .expect_err("a non-exact atomic nand ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    for layout in [U128, PTR] {
        assert_eq!(
            exact_nand(X86_64_LINUX, layout)
                .expect_err("an unsupported SeqCst atomic nand type is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_malformed_nand_shapes_are_typed_refusals() {
    for raw in [
        mismatched_nand_first_type_arg(),
        mismatched_nand_second_type_arg(),
        missing_nand_type_arg(),
        extra_nand_type_arg(),
        signed_amount_type_mismatch(),
        mismatched_nand_destination(),
        mismatched_nand_value(),
        integer_nand_address(),
        missing_nand_value(),
        extra_nand_argument(),
        missing_nand_target(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed nand case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic nand shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn exact_nand_widths_match_object_oracles() {
    check_exact_nand_widths_match_object_oracles();
}

#[test]
fn non_exact_nand_orderings_and_types_are_typed_refusals() {
    check_non_exact_nand_orderings_and_types_are_typed_refusals();
}

#[test]
fn malformed_nand_shapes_are_typed_refusals() {
    check_malformed_nand_shapes_are_typed_refusals();
}
