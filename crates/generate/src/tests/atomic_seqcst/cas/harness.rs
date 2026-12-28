use super::super::*;

pub(super) const U8_PAIR: LayoutId = LayoutId(12);
pub(super) const U16_PAIR: LayoutId = LayoutId(13);
pub(super) const U32_PAIR: LayoutId = LayoutId(14);
pub(in crate::tests::atomic_seqcst) const U64_PAIR: LayoutId = LayoutId(15);
pub(super) const PTR_PAIR: LayoutId = LayoutId(16);
pub(super) const PTR_PTR: LayoutId = LayoutId(17);

pub(super) fn pair_layout(width: u64, first: LayoutId) -> Layout {
    let bits = u16::try_from(width * 8).expect("the atomic width fits u16");
    pair_layout_for(
        width,
        first,
        Scalar::Int {
            bits,
            signed: false,
        },
    )
}

pub(super) fn pair_layout_for(width: u64, first: LayoutId, first_scalar: Scalar) -> Layout {
    Layout {
        size: (width + 1).div_ceil(width) * width,
        align: width,
        repr: Repr::ScalarPair(
            first_scalar,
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

pub(super) fn cas_layouts() -> LayoutTable {
    let mut layouts = layouts();
    layouts.0.extend([
        pair_layout(1, U8),
        pair_layout(2, U16),
        pair_layout(4, U32),
        pair_layout(8, U64),
        pair_layout_for(8, PTR, Scalar::Pointer),
        Layout {
            size: 8,
            align: 8,
            repr: Repr::Scalar(Scalar::Pointer),
            fields: Fields::Primitive,
            variants: Variants::Single {
                index: 0,
                discriminant: 0,
            },
            pointee: None,
        },
    ]);
    layouts
}

pub(super) fn cas_call(
    value_layout: LayoutId,
    pair_layout: LayoutId,
    const_args: Vec<u128>,
) -> Code {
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

pub(in crate::tests::atomic_seqcst) fn cas_raw(
    triple: &str,
    value_layout: LayoutId,
    pair_layout: LayoutId,
    const_args: Vec<u128>,
) -> RawInstance {
    let mut layout_table = cas_layouts();
    layout_table.0[PTR.0 as usize].pointee = Some(value_layout);
    let body = Body {
        kind: BodyKind::Function(cas_call(value_layout, pair_layout, const_args)),
        symbol: "atomiccas".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layout_table,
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

pub(super) fn cas_record(
    triple: &str,
    value_layout: LayoutId,
    pair_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(cas_raw(triple, value_layout, pair_layout, const_args))
}

pub(super) fn exact_cas(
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

pub(super) fn exact_signed_cas(
    triple: &str,
    value_layout: LayoutId,
    pair_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let mut raw = cas_raw(
        triple,
        value_layout,
        pair_layout,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    );
    let Repr::ScalarPair(first, _) = &mut raw.body.layouts.0[pair_layout.0 as usize].repr else {
        panic!("the signed cas destination layout is a scalar pair")
    };
    let Scalar::Int { bits, .. } = *first else {
        panic!("the signed cas destination first scalar is an integer")
    };
    *first = Scalar::Int { bits, signed: true };
    let Fields::Offsets(fields) = &mut raw.body.layouts.0[pair_layout.0 as usize].fields else {
        panic!("the signed cas destination layout has field offsets")
    };
    fields[0].layout = value_layout;
    generate_raw(raw)
}

pub(super) fn exact_pointer_raw(triple: &str) -> RawInstance {
    let mut raw = cas_raw(
        triple,
        PTR,
        PTR_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    );
    raw.body.layouts.0[PTR.0 as usize].pointee = Some(U64);
    raw.body.layouts.0[PTR_PTR.0 as usize].pointee = Some(PTR);
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    code.locals[1] = PTR_PTR;
    raw.abis.0[0].args[0].layout = PTR_PTR;
    raw
}

pub(super) fn exact_pointer_cas(
    triple: &str,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(exact_pointer_raw(triple))
}

pub(in crate::tests::atomic_seqcst) fn mutate_cas_call(
    raw: &mut RawInstance,
) -> &mut TerminatorKind {
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the cas test body is a function")
    };
    &mut code.blocks[0].terminator.kind
}

pub(super) fn exact_raw() -> RawInstance {
    cas_raw(
        X86_64_LINUX,
        U64,
        U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    )
}

pub(super) fn aarch64_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}
