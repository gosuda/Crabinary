use super::*;

fn xchg_call(result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_xchg".to_owned(),
            type_args: vec![result_layout],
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

pub(super) fn xchg_raw(
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(xchg_call(result_layout, const_args)),
        symbol: "atomicxchg".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst xchg test")),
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

fn xchg_record(
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(xchg_raw(triple, result_layout, const_args))
}

fn exact_xchg(
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    xchg_record(triple, result_layout, vec![ATOMIC_ORDERING_SEQ_CST])
}

fn mutate_xchg_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xchg test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn mismatched_xchg_type_arg() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_xchg_call(&mut raw)
    else {
        panic!("the xchg test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn mismatched_xchg_destination() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xchg test body is a function")
    };
    code.locals[0] = U32;
    raw.abis.0[0].ret.layout = U32;
    raw
}

fn mismatched_xchg_value() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xchg test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn integer_xchg_address() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the xchg test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn missing_xchg_value() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_xchg_call(&mut raw) else {
        panic!("the xchg test starts with a call")
    };
    args.pop();
    raw
}

fn extra_xchg_argument() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { args, .. } = mutate_xchg_call(&mut raw) else {
        panic!("the xchg test starts with a call")
    };
    args.push(Operand::Copy(place(2)));
    raw
}

fn missing_xchg_target() -> RawInstance {
    let mut raw = xchg_raw(X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST]);
    let TerminatorKind::Call { target, .. } = mutate_xchg_call(&mut raw) else {
        panic!("the xchg test starts with a call")
    };
    *target = None;
    raw
}

fn aarch64_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_xchg_loop(text: &[u8], load_base: u32, store_base: u32, width: u64) {
    let words = aarch64_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(|load| store.is_some_and(|store| load < store)) && retry,
        "AArch64 {width}-bit SeqCst xchg is not a load-acquire/store-release exclusive retry loop: {text:02x?}"
    );
}

fn check_exact_xchg_widths_match_object_oracles() {
    let shapes = [
        (U8, vec![0x86, 0x07], 0x085f_fc00, 0x0818_fc00, 8),
        (U16, vec![0x66, 0x87, 0x07], 0x485f_fc00, 0x4818_fc00, 16),
        (U32, vec![0x87, 0x07], 0x885f_fc00, 0x8818_fc00, 32),
        (U64, vec![0x48, 0x87, 0x07], 0xc85f_fc00, 0xc818_fc00, 64),
        (PTR, vec![0x48, 0x87, 0x07], 0xc85f_fc00, 0xc818_fc00, 64),
    ];
    for (layout, x86_xchg, load_base, store_base, width) in shapes {
        let x86 = exact_xchg(X86_64_LINUX, layout).expect("x86 SeqCst xchg generation succeeds");
        let x86_text = text(&x86);
        assert!(
            contains(&x86_text, &x86_xchg),
            "x86 {width}-bit SeqCst xchg is not the pinned xchg oracle: {x86_text:02x?}"
        );
        let aarch64 =
            exact_xchg(AARCH64_LINUX, layout).expect("AArch64 SeqCst xchg generation succeeds");
        assert_aarch64_xchg_loop(&text(&aarch64), load_base, store_base, width);
    }
}

fn check_exact_xchg_orderings_match_seqcst_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let seqcst = exact_xchg(triple, U64).expect("SeqCst atomic xchg generation succeeds");
        for ordering in [
            ATOMIC_ORDERING_RELAXED,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_ACQ_REL,
        ] {
            let weaker = xchg_record(triple, U64, vec![ordering])
                .expect("valid atomic xchg ordering generation succeeds");
            assert_eq!(
                text(&weaker),
                text(&seqcst),
                "{triple} ordering {ordering} does not use the SeqCst atomic-xchg implementation"
            );
        }
    }
}

fn check_non_exact_xchg_orderings_are_typed_refusals() {
    for const_args in [
        vec![4],
        vec![5],
        vec![6],
        vec![],
        vec![ATOMIC_ORDERING_SEQ_CST, 0],
        vec![ATOMIC_ORDERING_SEQ_CST, 0, 0],
    ] {
        assert_eq!(
            xchg_record(X86_64_LINUX, U64, const_args)
                .expect_err("a non-exact atomic xchg ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
    assert_eq!(
        exact_xchg(X86_64_LINUX, U128)
            .expect_err("an i128 SeqCst atomic xchg is refused")
            .name(),
        "atomics"
    );
}

fn check_malformed_xchg_shapes_are_typed_refusals() {
    for raw in [
        mismatched_xchg_type_arg(),
        mismatched_xchg_destination(),
        mismatched_xchg_value(),
        integer_xchg_address(),
        missing_xchg_value(),
        extra_xchg_argument(),
        missing_xchg_target(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed xchg case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic xchg shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn exact_xchg_widths_match_object_oracles() {
    check_exact_xchg_widths_match_object_oracles();
}

#[test]
fn exact_xchg_orderings_match_seqcst_object_oracle() {
    check_exact_xchg_orderings_match_seqcst_object_oracle();
}

#[test]
fn non_exact_xchg_orderings_are_typed_refusals() {
    check_non_exact_xchg_orderings_are_typed_refusals();
}

#[test]
fn malformed_xchg_shapes_are_typed_refusals() {
    check_malformed_xchg_shapes_are_typed_refusals();
}
