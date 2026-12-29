use super::*;

fn mismatched_type_arg(store: bool, type_layout: LayoutId) -> RawInstance {
    let mut raw = raw(store, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST, 0]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    let TerminatorKind::Call { callee, .. } = &mut code.blocks[0].terminator.kind else {
        panic!("the atomic test entry is a call")
    };
    let Callee::Intrinsic { type_args, .. } = callee else {
        panic!("the atomic test callee is an intrinsic")
    };
    type_args[0] = type_layout;
    raw
}

fn integer_address() -> RawInstance {
    let mut raw = raw(false, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST, 0]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn check_x86_seqcst_load_matches_pinned_oracle() {
    let record = record(false, X86_64_LINUX, U64).expect("SeqCst atomic load generation succeeds");
    let text = text(&record);
    assert!(
        contains(&text, &[0x48, 0x8b, 0x07]),
        "x86 SeqCst atomic load is not the pinned plain mov oracle: {text:02x?}"
    );
}

fn check_x86_seqcst_store_matches_pinned_oracle() {
    let record = record(true, X86_64_LINUX, U64).expect("SeqCst atomic store generation succeeds");
    let text = text(&record);
    let fence = text
        .windows(3)
        .position(|window| window == [0x0f, 0xae, 0xf0])
        .unwrap_or_else(|| panic!("x86 SeqCst atomic store has no mfence: {text:02x?}"));
    assert!(
        text[..fence]
            .windows(3)
            .any(|window| { window[0] == 0x48 && window[1] == 0x89 && window[2] & 0xc7 == 0x07 }),
        "x86 SeqCst atomic store has no memory store before its mfence: {text:02x?}"
    );
}

fn check_aarch64_seqcst_load_store_match_pinned_oracle() {
    let load = record(false, AARCH64_LINUX, U64).expect("AArch64 atomic load generation succeeds");
    let store = record(true, AARCH64_LINUX, U64).expect("AArch64 atomic store generation succeeds");
    let load_text = text(&load);
    let store_text = text(&store);
    assert!(
        load_text
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .any(|word| { word & 0xffff_fc00 == 0xc8df_fc00 }),
        "AArch64 SeqCst atomic load is not the pinned ldar oracle: {load_text:02x?}"
    );
    assert!(
        store_text
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .any(|word| { word & 0xffff_fc00 == 0xc89f_fc00 }),
        "AArch64 SeqCst atomic store is not the pinned stlr oracle: {store_text:02x?}"
    );
}

fn check_relaxed_acquire_loads_match_seqcst_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let seqcst = record(false, triple, U64).expect("SeqCst atomic load generation succeeds");
        for ordering in [ATOMIC_ORDERING_RELAXED, ATOMIC_ORDERING_ACQUIRE] {
            let relaxed_or_acquire = record_with_consts(false, triple, U64, vec![ordering, 0])
                .expect("relaxed and acquire atomic load generation succeeds");
            assert_eq!(
                text(&relaxed_or_acquire),
                text(&seqcst),
                "{triple} ordering {ordering} does not use the SeqCst atomic-load implementation"
            );
        }
    }
}

fn check_relaxed_release_stores_match_seqcst_object_oracle() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let seqcst = record(true, triple, U64).expect("SeqCst atomic store generation succeeds");
        for ordering in [ATOMIC_ORDERING_RELAXED, ATOMIC_ORDERING_RELEASE] {
            let relaxed_or_release = record_with_consts(true, triple, U64, vec![ordering, 0])
                .expect("relaxed and release atomic store generation succeeds");
            assert_eq!(
                text(&relaxed_or_release),
                text(&seqcst),
                "{triple} ordering {ordering} does not use the SeqCst atomic-store implementation"
            );
        }
    }
}

fn check_non_seqcst_and_i128_are_typed_refusals() {
    for const_args in [
        vec![ATOMIC_ORDERING_RELEASE, 0],
        vec![ATOMIC_ORDERING_ACQ_REL, 0],
        vec![4, 0],
        vec![5, 0],
        vec![6, 0],
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, 0, 0],
    ] {
        assert_eq!(
            record_with_consts(false, X86_64_LINUX, U64, const_args)
                .expect_err("an invalid atomic load ordering shape is refused")
                .name(),
            "atomics"
        );
    }
    assert_eq!(
        record(false, X86_64_LINUX, U128)
            .expect_err("an i128 SeqCst atomic load is refused")
            .name(),
        "atomics"
    );
    for const_args in [
        vec![ATOMIC_ORDERING_ACQUIRE, 0],
        vec![ATOMIC_ORDERING_ACQ_REL, 0],
        vec![4, 0],
        vec![5, 0],
        vec![6, 0],
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, 0, 0],
    ] {
        assert_eq!(
            record_with_consts(true, X86_64_LINUX, U64, const_args)
                .expect_err("an invalid atomic store ordering shape is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_mismatched_atomic_shapes_are_typed_refusals() {
    for raw in [
        mismatched_type_arg(false, U32),
        mismatched_type_arg(true, U32),
        integer_address(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("mismatched atomic case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a mismatched atomic intrinsic shape is refused")
                .name(),
            "atomics"
        );
    }
}

fn check_volatile_memory_orderings_match_nonvolatile_object_oracles() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        for ordering in [
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELAXED,
        ] {
            let plain = record_with_consts(false, triple, U64, vec![ordering, 0])
                .expect("non-volatile atomic load generation succeeds");
            let volatile = record_with_consts(false, triple, U64, vec![ordering, 1])
                .expect("volatile atomic load generation succeeds");
            assert_eq!(
                text(&volatile),
                text(&plain),
                "{triple} volatile load ordering {ordering} does not use the pinned atomic load implementation"
            );
        }
        for ordering in [
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_RELAXED,
        ] {
            let plain = record_with_consts(true, triple, U64, vec![ordering, 0])
                .expect("non-volatile atomic store generation succeeds");
            let volatile = record_with_consts(true, triple, U64, vec![ordering, 1])
                .expect("volatile atomic store generation succeeds");
            assert_eq!(
                text(&volatile),
                text(&plain),
                "{triple} volatile store ordering {ordering} does not use the pinned atomic store implementation"
            );
        }
    }
}

fn ir_text(store: bool, volatile: u128) -> String {
    let raw = raw(
        store,
        X86_64_LINUX,
        U64,
        vec![ATOMIC_ORDERING_SEQ_CST, volatile],
    );
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the volatile atomic instance verifies");
    crate::lower::lower_body_ir(body.body(), abis, options())
        .expect("volatile atomic Cranelift lowering succeeds")
}

fn instruction_line(ir: &str, name: &str) -> String {
    ir.lines()
        .find(|line| line.contains(name))
        .unwrap_or_else(|| panic!("the lowered function has no {name} instruction: {ir}"))
        .to_owned()
}

fn check_volatile_clif_memflags() {
    for (store, name) in [(false, "atomic_load"), (true, "atomic_store")] {
        let volatile = instruction_line(&ir_text(store, 1), name);
        assert!(
            volatile.split_whitespace().any(|part| part == "volatile"),
            "{name} does not carry the volatile memory flag: {volatile}"
        );
        let plain = instruction_line(&ir_text(store, 0), name);
        assert!(
            !plain.split_whitespace().any(|part| part == "volatile"),
            "non-volatile {name} carries the volatile memory flag: {plain}"
        );
    }
}

fn check_invalid_volatile_memory_shapes_are_typed_refusals() {
    for store in [false, true] {
        for volatile in [2, 3, u128::MAX] {
            assert_eq!(
                record_with_consts(
                    store,
                    X86_64_LINUX,
                    U64,
                    vec![ATOMIC_ORDERING_SEQ_CST, volatile],
                )
                .expect_err("a non-boolean atomic volatility bit is refused")
                .name(),
                "atomics"
            );
        }
    }
    for ordering in [
        ATOMIC_ORDERING_RELEASE,
        ATOMIC_ORDERING_ACQ_REL,
        4,
        5,
        6,
        8,
        u128::MAX,
    ] {
        assert_eq!(
            record_with_consts(false, X86_64_LINUX, U64, vec![ordering, 1])
                .expect_err("an invalid volatile atomic load ordering is refused")
                .name(),
            "atomics"
        );
    }
    for ordering in [
        ATOMIC_ORDERING_ACQUIRE,
        ATOMIC_ORDERING_ACQ_REL,
        4,
        5,
        6,
        8,
        u128::MAX,
    ] {
        assert_eq!(
            record_with_consts(true, X86_64_LINUX, U64, vec![ordering, 1])
                .expect_err("an invalid volatile atomic store ordering is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn x86_seqcst_load_matches_pinned_oracle() {
    check_x86_seqcst_load_matches_pinned_oracle();
}

#[test]
fn x86_seqcst_store_matches_pinned_oracle() {
    check_x86_seqcst_store_matches_pinned_oracle();
}

#[test]
fn aarch64_seqcst_load_store_match_pinned_oracle() {
    check_aarch64_seqcst_load_store_match_pinned_oracle();
}

#[test]
fn relaxed_acquire_loads_match_seqcst_object_oracle() {
    check_relaxed_acquire_loads_match_seqcst_object_oracle();
}

#[test]
fn relaxed_release_stores_match_seqcst_object_oracle() {
    check_relaxed_release_stores_match_seqcst_object_oracle();
}

#[test]
fn non_seqcst_and_i128_are_typed_refusals() {
    check_non_seqcst_and_i128_are_typed_refusals();
}

#[test]
fn mismatched_atomic_shapes_are_typed_refusals() {
    check_mismatched_atomic_shapes_are_typed_refusals();
}

#[test]
fn volatile_memory_orderings_match_nonvolatile_object_oracles() {
    check_volatile_memory_orderings_match_nonvolatile_object_oracles();
}

#[test]
fn invalid_volatile_memory_shapes_are_typed_refusals() {
    check_invalid_volatile_memory_shapes_are_typed_refusals();
}

#[test]
fn volatile_clif_memflags() {
    check_volatile_clif_memflags();
}
