use super::*;

fn fence_call(const_args: Vec<u128>) -> Code {
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: "atomic_fence".to_owned(),
            type_args: Vec::new(),
            const_args,
        },
        args: Vec::new(),
        destination: place(1),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    Code {
        abi: AbiId(0),
        locals: vec![UNIT, UNIT],
        arg_count: 0,
        blocks: vec![call, block(TerminatorKind::Return)],
    }
}

fn fence_raw(triple: &str, const_args: Vec<u128>) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(fence_call(const_args)),
        symbol: "atomicfence".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate seqcst fence test")),
        body,
        abis: AbiRecords(vec![abi(
            Vec::new(),
            ArgAbi {
                layout: UNIT,
                mode: PassMode::Ignore,
            },
        )]),
    }
}

fn fence_record(
    triple: &str,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(fence_raw(triple, const_args))
}

fn nonempty_fence_type_args() -> RawInstance {
    let mut raw = fence_raw(X86_64_LINUX, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the fence test body is a function")
    };
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { type_args, .. },
        ..
    } = &mut code.blocks[0].terminator.kind
    else {
        panic!("the fence test starts with an intrinsic call")
    };
    type_args.push(UNIT);
    raw
}

fn nonempty_fence_args() -> RawInstance {
    let mut raw = fence_raw(X86_64_LINUX, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the fence test body is a function")
    };
    let TerminatorKind::Call { args, .. } = &mut code.blocks[0].terminator.kind else {
        panic!("the fence test starts with a call")
    };
    args.push(Operand::Copy(place(1)));
    raw
}

fn missing_fence_target() -> RawInstance {
    let mut raw = fence_raw(X86_64_LINUX, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the fence test body is a function")
    };
    let TerminatorKind::Call { target, .. } = &mut code.blocks[0].terminator.kind else {
        panic!("the fence test starts with a call")
    };
    *target = None;
    raw
}

fn non_unit_fence_destination() -> RawInstance {
    let mut raw = fence_raw(X86_64_LINUX, vec![ATOMIC_ORDERING_SEQ_CST]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the fence test body is a function")
    };
    code.locals[1] = U64;
    raw
}

fn check_x86_seqcst_fence_matches_pinned_oracle() {
    let record = fence_record(X86_64_LINUX, vec![ATOMIC_ORDERING_SEQ_CST])
        .expect("x86 SeqCst fence generation succeeds");
    let text = text(&record);
    assert!(
        contains(&text, &[0x0f, 0xae, 0xf0]),
        "x86 SeqCst fence is not the pinned mfence oracle: {text:02x?}"
    );
}

fn check_aarch64_seqcst_fence_matches_pinned_oracle() {
    let record = fence_record(AARCH64_LINUX, vec![ATOMIC_ORDERING_SEQ_CST])
        .expect("AArch64 SeqCst fence generation succeeds");
    let text = text(&record);
    assert!(
        text.as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .any(|word| word == 0xd503_3bbf),
        "AArch64 SeqCst fence is not the pinned dmb ish oracle: {text:02x?}"
    );
}

fn check_exact_fence_orderings_match_seqcst_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let seqcst = fence_record(triple, vec![ATOMIC_ORDERING_SEQ_CST])
            .expect("SeqCst fence generation succeeds");
        for ordering in [
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_ACQ_REL,
        ] {
            let weaker = fence_record(triple, vec![ordering])
                .expect("valid atomic fence ordering generation succeeds");
            assert_eq!(
                text(&weaker),
                text(&seqcst),
                "{triple} ordering {ordering} does not use the SeqCst fence implementation"
            );
        }
    }
}

fn check_invalid_fence_ordering_bits_are_typed_refusals() {
    for const_args in [
        vec![ATOMIC_ORDERING_RELAXED],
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
            fence_record(X86_64_LINUX, const_args)
                .expect_err("an invalid atomic fence ordering or shape is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_malformed_fence_shapes_are_typed_refusals() {
    for raw in [
        nonempty_fence_type_args(),
        nonempty_fence_args(),
        missing_fence_target(),
        non_unit_fence_destination(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("malformed fence case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a malformed atomic fence shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn x86_seqcst_fence_matches_pinned_oracle() {
    check_x86_seqcst_fence_matches_pinned_oracle();
}

#[test]
fn aarch64_seqcst_fence_matches_pinned_oracle() {
    check_aarch64_seqcst_fence_matches_pinned_oracle();
}

#[test]
fn exact_fence_orderings_match_seqcst_object_oracle() {
    check_exact_fence_orderings_match_seqcst_object_oracle();
}

#[test]
fn invalid_fence_ordering_bits_are_typed_refusals() {
    check_invalid_fence_ordering_bits_are_typed_refusals();
}

#[test]
fn malformed_fence_shapes_are_typed_refusals() {
    check_malformed_fence_shapes_are_typed_refusals();
}
