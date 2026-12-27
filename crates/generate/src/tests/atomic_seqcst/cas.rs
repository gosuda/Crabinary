use super::*;

const U8_PAIR: LayoutId = LayoutId(11);
const U16_PAIR: LayoutId = LayoutId(12);
const U32_PAIR: LayoutId = LayoutId(13);
const U64_PAIR: LayoutId = LayoutId(14);

fn pair_layout(width: u64, first: LayoutId) -> Layout {
    let bits = u16::try_from(width * 8).expect("the atomic width fits u16");
    Layout {
        size: (width + 1).div_ceil(width) * width,
        align: width,
        repr: Repr::ScalarPair(
            Scalar::Int {
                bits,
                signed: false,
            },
            Scalar::Int {
                bits: 8,
                signed: false,
            },
        ),
        fields: Fields::Offsets(vec![
            instance::layout::Field {
                offset: 0,
                layout: first,
            },
            instance::layout::Field {
                offset: width,
                layout: U8,
            },
        ]),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn cas_layouts() -> LayoutTable {
    let mut layouts = layouts();
    layouts.0.extend([
        pair_layout(1, U8),
        pair_layout(2, U16),
        pair_layout(4, U32),
        pair_layout(8, U64),
    ]);
    layouts
}

fn cas_call(value_layout: LayoutId, pair_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_cxchg".to_owned(),
            type_args: vec![value_layout],
            const_args,
        },
        args: vec![
            Operand::Copy(place(1)),
            Operand::Copy(place(2)),
            Operand::Copy(place(3)),
        ],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    Code {
        abi: AbiId(0),
        locals: vec![pair_layout, PTR, value_layout, value_layout],
        arg_count: 3,
        blocks: vec![call, block(TerminatorKind::Return)],
    }
}

fn cas_raw(
    triple: &str,
    value_layout: LayoutId,
    pair_layout: LayoutId,
    const_args: Vec<u128>,
) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(cas_call(value_layout, pair_layout, const_args)),
        symbol: "atomiccas".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: cas_layouts(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst cas test")),
        body,
        abis: AbiRecords(vec![abi(
            vec![direct(PTR), direct(value_layout), direct(value_layout)],
            ArgAbi {
                layout: pair_layout,
                mode: PassMode::Pair(Extension::None, Extension::None),
            },
        )]),
    }
}

fn cas_record(
    triple: &str,
    value_layout: LayoutId,
    pair_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(cas_raw(triple, value_layout, pair_layout, const_args))
}

fn exact_cas(
    triple: &str,
    value_layout: LayoutId,
    pair_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    cas_record(
        triple,
        value_layout,
        pair_layout,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    )
}

fn mutate_cas_call(raw: &mut RawInstance) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

fn exact_raw() -> RawInstance {
    cas_raw(
        X86_64_LINUX,
        U64,
        U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    )
}

fn mismatched_cas_type_arg() -> RawInstance {
    let mut raw = exact_raw();
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = mutate_cas_call(&mut raw)
    else {
        panic!("the cas test starts with an intrinsic call")
    };
    type_args[0] = U32;
    raw
}

fn integer_cas_address() -> RawInstance {
    let mut raw = exact_raw();
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn mismatched_cas_expected() -> RawInstance {
    let mut raw = exact_raw();
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[2] = U32;
    raw.abis.0[0].args[1].layout = U32;
    raw
}

fn mismatched_cas_replacement() -> RawInstance {
    let mut raw = exact_raw();
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[3] = U32;
    raw.abis.0[0].args[2].layout = U32;
    raw
}

fn mismatched_cas_destination() -> RawInstance {
    let mut raw = exact_raw();
    let Repr::ScalarPair(_, second) = &mut raw.body.layouts.0[U64_PAIR.0 as usize].repr else {
        panic!("the cas destination layout is a scalar pair")
    };
    *second = Scalar::Int {
        bits: 8,
        signed: true,
    };
    raw
}

fn wrong_pair_cas_destination() -> RawInstance {
    cas_raw(
        X86_64_LINUX,
        U32,
        U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    )
}

fn missing_cas_target() -> RawInstance {
    let mut raw = exact_raw();
    let TerminatorKind::Call { target, .. } = mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    *target = None;
    raw
}

fn unwinding_cas() -> RawInstance {
    let mut raw = exact_raw();
    let TerminatorKind::Call { unwind, .. } = mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    *unwind = UnwindAction::Cleanup(BlockId(1));
    raw
}

fn missing_cas_argument() -> RawInstance {
    let mut raw = exact_raw();
    let TerminatorKind::Call { args, .. } = mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    args.pop();
    raw
}

fn extra_cas_argument() -> RawInstance {
    let mut raw = exact_raw();
    let TerminatorKind::Call { args, .. } = mutate_cas_call(&mut raw) else {
        panic!("the cas test starts with a call")
    };
    args.push(Operand::Copy(place(3)));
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

fn assert_aarch64_cas_loop(text: &[u8], load_base: u32, store_base: u32, compare: u32, width: u64) {
    let words = aarch64_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let compare_position = words.iter().position(|word| *word == compare);
    let mismatch_branch = words.iter().position(|word| *word == 0x5400_0061);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let retry = words.iter().position(|word| *word == 0xb5ff_ff98);
    let ordered = match (load, compare_position, mismatch_branch, store, retry) {
        (Some(load), Some(compare), Some(branch), Some(store), Some(retry)) => {
            load < compare && compare < branch && branch < store && store < retry
        }
        _ => false,
    };
    let success = words.iter().any(|word| word & 0xffff_ffe0 == 0x9a9f_17e0);
    assert!(
        ordered && success,
        "AArch64 {width}-bit strong SeqCst CAS is not an ordered exclusive compare-exchange loop with equality materialization: {text:02x?}"
    );
}

fn x86_cmpxchg_positions(text: &[u8], width: u64) -> Vec<usize> {
    (0..text.len().saturating_sub(2))
        .filter(|index| {
            text[*index] == 0x0f && super::x86::cmpxchg_width_matches(text, *index, width)
        })
        .collect()
}

fn assert_x86_cas_shape(text: &[u8], width: u64) {
    let positions = x86_cmpxchg_positions(text, width);
    let single = positions.len() == 1;
    let no_retry = positions
        .first()
        .is_some_and(|position| !super::x86::retry_after(text, *position));
    let equality = positions.first().is_some_and(|position| {
        text[*position..]
            .windows(2)
            .any(|window| window == [0x0f, 0x94])
    });
    assert!(
        single && no_retry && equality,
        "x86 {width}-bit strong SeqCst CAS is not one lock cmpxchg plus equality materialization: {text:02x?}"
    );
}

fn check_exact_cas_widths_match_object_oracles() {
    let shapes = [
        (U8, U8_PAIR, 0x085f_fc00, 0x0818_fc00, 0xeb3a_037f, 8),
        (U16, U16_PAIR, 0x485f_fc00, 0x4818_fc00, 0xeb3a_237f, 16),
        (U32, U32_PAIR, 0x885f_fc00, 0x8818_fc00, 0x6b1a_037f, 32),
        (U64, U64_PAIR, 0xc85f_fc00, 0xc818_fc00, 0xeb1a_037f, 64),
    ];
    for (value_layout, pair_layout, load_base, store_base, compare, width) in shapes {
        let x86 = exact_cas(X86_64_LINUX, value_layout, pair_layout)
            .expect("x86 strong SeqCst CAS generation succeeds");
        assert_x86_cas_shape(&text(&x86), width);
        let aarch64 = exact_cas(AARCH64_LINUX, value_layout, pair_layout)
            .expect("AArch64 strong SeqCst CAS generation succeeds");
        assert_aarch64_cas_loop(&text(&aarch64), load_base, store_base, compare, width);
    }
}

fn check_non_exact_cas_orderings_are_typed_refusals() {
    for const_args in [
        vec![0, ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, 0],
        vec![4, 4],
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST, 0],
    ] {
        assert_eq!(
            cas_record(X86_64_LINUX, U64, U64_PAIR, const_args)
                .expect_err("a non-exact strong CAS ordering shape is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_malformed_cas_shapes_are_typed_refusals() {
    for raw in [
        mismatched_cas_type_arg(),
        integer_cas_address(),
        mismatched_cas_expected(),
        mismatched_cas_replacement(),
        mismatched_cas_destination(),
        wrong_pair_cas_destination(),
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

fn check_unwinding_cas_is_a_typed_refusal() {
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

#[test]
fn exact_cas_widths_match_object_oracles() {
    check_exact_cas_widths_match_object_oracles();
}

#[test]
fn non_exact_cas_orderings_are_typed_refusals() {
    check_non_exact_cas_orderings_are_typed_refusals();
}

#[test]
fn malformed_cas_shapes_are_typed_refusals() {
    check_malformed_cas_shapes_are_typed_refusals();
}

#[test]
fn unwinding_cas_is_a_typed_refusal() {
    check_unwinding_cas_is_a_typed_refusal();
}
