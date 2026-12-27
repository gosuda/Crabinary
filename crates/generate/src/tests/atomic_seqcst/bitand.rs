use super::*;

fn bitand_call(result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_and".to_owned(),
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

fn bitand_raw(triple: &str, result_layout: LayoutId, const_args: Vec<u128>) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(bitand_call(result_layout, const_args)),
        symbol: "atomicand".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst bitand test")),
        body,
        abis: AbiRecords(vec![abi(
            vec![direct(PTR), direct(result_layout)],
            direct(result_layout),
        )]),
    }
}

fn bitand_record(
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(bitand_raw(triple, result_layout, const_args))
}

fn exact_bitand(
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    bitand_record(triple, result_layout, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn mutate_bitand_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the bitand test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn mismatched_bitand_first_type_arg() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_bitand_call(&mut raw)
    else {
        panic!("the bitand test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn mismatched_bitand_second_type_arg() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_bitand_call(&mut raw)
    else {
        panic!("the bitand test starts with an intrinsic call")
    };
    type_args[1] = U32;
    raw
}

fn missing_bitand_type_arg() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_bitand_call(&mut raw)
    else {
        panic!("the bitand test starts with an intrinsic call")
    };
    type_args.pop();
    raw
}

fn extra_bitand_type_arg() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_bitand_call(&mut raw)
    else {
        panic!("the bitand test starts with an intrinsic call")
    };
    type_args.push(U64);
    raw
}

fn signed_amount_type_mismatch() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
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
    } = mutate_bitand_call(&mut raw)
    else {
        panic!("the bitand test starts with an intrinsic call")
    };
    type_args[1] = signed;
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the bitand test body is a function")
    };
    code.locals[2] = signed;
    raw.abis.0[0].args[1].layout = signed;
    raw
}

fn mismatched_bitand_destination() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the bitand test body is a function")
    };
    code.locals[0] = U32;
    raw.abis.0[0].ret.layout = U32;
    raw
}

fn mismatched_bitand_value() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the bitand test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn integer_bitand_address() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the bitand test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn missing_bitand_value() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_bitand_call(&mut raw) else {
        panic!("the bitand test starts with a call")
    };
    args.pop();
    raw
}

fn extra_bitand_argument() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_bitand_call(&mut raw) else {
        panic!("the bitand test starts with a call")
    };
    args.push(Operand::Copy(place(2)));
    raw
}

fn missing_bitand_target() -> RawInstance {
    let mut raw = bitand_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { target, .. } = mutate_bitand_call(&mut raw) else {
        panic!("the bitand test starts with a call")
    };
    *target = None;
    raw
}

fn aarch64_and_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_bitand_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    and_base: u32,
    width: u64,
) {
    let words = aarch64_and_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let and = words.iter().position(|word| word & 0xffe0_fc00 == and_base);
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(
            |load| and.is_some_and(|and| store.is_some_and(|store| load < and && and < store))
        ) && retry,
        "AArch64 {width}-bit SeqCst atomic-and is not a load-acquire/and/store-release exclusive retry loop: {text:02x?}"
    );
}

fn x86_cmpxchg_shape(width: u64) -> (u8, bool, bool) {
    match width {
        8 => (0xb0, false, false),
        16 => (0xb1, true, false),
        32 => (0xb1, false, false),
        64 => (0xb1, false, true),
        _ => unreachable!("the atomic-and widths are 8, 16, 32, or 64 bits"),
    }
}

fn x86_cmpxchg_width_matches(text: &[u8], index: usize, width: u64) -> bool {
    let rex = index > 0 && (0x40..=0x4f).contains(&text[index - 1]);
    let wide = rex && text[index - 1] & 8 == 8;
    let prefix_end = index - usize::from(rex);
    let prefixes = &text[prefix_end.saturating_sub(4)..prefix_end];
    let (opcode, operand_size, expected_wide) = x86_cmpxchg_shape(width);
    text[index + 1] == opcode
        && prefixes.contains(&0xf0)
        && prefixes.contains(&0x66) == operand_size
        && wide == expected_wide
}

fn x86_cmpxchg_position(text: &[u8], width: u64) -> Option<usize> {
    (0..text.len().saturating_sub(2)).find(|index| {
        text[*index] == 0x0f
            && x86_cmpxchg_width_matches(text, *index, width)
            && text.get(*index + 2).is_some_and(|modrm| modrm >> 6 != 3)
    })
}

fn x86_retry_after(text: &[u8], position: usize) -> bool {
    let end = (position + 14).min(text.len());
    let after = &text[position + 3..end];
    after
        .windows(2)
        .any(|window| window[0] == 0x75 && window[1] >= 0x80)
        || after
            .windows(6)
            .any(|window| window[0] == 0x0f && window[1] == 0x85 && window[5] == 0xff)
}

fn assert_x86_bitand_loop(text: &[u8], width: u64) {
    let position = x86_cmpxchg_position(text, width).unwrap_or_else(|| {
        panic!("x86 {width}-bit SeqCst atomic-and has no width-correct lock cmpxchg: {text:02x?}")
    });
    let before = &text[position.saturating_sub(16)..position];
    let and = before
        .windows(3)
        .any(|window| (0x48..=0x4f).contains(&window[0]) && window[1] == 0x23);
    assert!(
        and && x86_retry_after(text, position),
        "x86 {width}-bit SeqCst atomic-and is not a wide-and lock-cmpxchg retry loop: {text:02x?}"
    );
}

fn check_exact_bitand_widths_match_object_oracles() {
    let shapes = [
        (U8, 0x085f_fc00, 0x0818_fc00, 0x0a00_0000, 8),
        (U16, 0x485f_fc00, 0x4818_fc00, 0x0a00_0000, 16),
        (U32, 0x885f_fc00, 0x8818_fc00, 0x0a00_0000, 32),
        (U64, 0xc85f_fc00, 0xc818_fc00, 0x8a00_0000, 64),
    ];
    for (layout, load_base, store_base, and_base, width) in shapes {
        let x86 =
            exact_bitand(X86_64_LINUX, layout).expect("x86 SeqCst bitand generation succeeds");
        assert_x86_bitand_loop(&text(&x86), width);
        let aarch64 =
            exact_bitand(AARCH64_LINUX, layout).expect("AArch64 SeqCst bitand generation succeeds");
        assert_aarch64_bitand_loop(&text(&aarch64), load_base, store_base, and_base, width);
    }
}

fn check_non_exact_bitand_orderings_and_types_are_typed_refusals() {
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
            bitand_record(X86_64_LINUX, U64, const_args)
                .expect_err("a non-exact atomic bitand ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    for layout in [U128, PTR] {
        assert_eq!(
            exact_bitand(X86_64_LINUX, layout)
                .expect_err("an unsupported SeqCst atomic bitand type is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_malformed_bitand_shapes_are_typed_refusals() {
    for raw in [
        mismatched_bitand_first_type_arg(),
        mismatched_bitand_second_type_arg(),
        missing_bitand_type_arg(),
        extra_bitand_type_arg(),
        signed_amount_type_mismatch(),
        mismatched_bitand_destination(),
        mismatched_bitand_value(),
        integer_bitand_address(),
        missing_bitand_value(),
        extra_bitand_argument(),
        missing_bitand_target(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed bitand case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic bitand shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn exact_bitand_widths_match_object_oracles() {
    check_exact_bitand_widths_match_object_oracles();
}

#[test]
fn non_exact_bitand_orderings_and_types_are_typed_refusals() {
    check_non_exact_bitand_orderings_and_types_are_typed_refusals();
}

#[test]
fn malformed_bitand_shapes_are_typed_refusals() {
    check_malformed_bitand_shapes_are_typed_refusals();
}
