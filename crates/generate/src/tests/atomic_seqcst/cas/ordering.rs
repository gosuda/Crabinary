use super::super::*;
use super::harness;

fn weak_raw(raw: RawInstance) -> RawInstance {
    let mut raw = raw;
    let TerminatorKind::Call {
        callee: Callee::Intrinsic { name, .. },
        ..
    } = harness::mutate_cas_call(&mut raw)
    else {
        panic!("the cas test terminator is an intrinsic call")
    };
    assert_eq!(name, "atomic_cxchg");
    *name = "atomic_cxchgweak".to_owned();
    raw
}

fn valid_cas_ordering_pairs() -> Vec<[u128; 2]> {
    let mut pairs = Vec::new();
    for success in [
        ATOMIC_ORDERING_SEQ_CST,
        ATOMIC_ORDERING_ACQ_REL,
        ATOMIC_ORDERING_RELEASE,
        ATOMIC_ORDERING_ACQUIRE,
        ATOMIC_ORDERING_RELAXED,
    ] {
        for failure in [
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELAXED,
        ] {
            pairs.push([success, failure]);
        }
    }
    pairs
}

fn cas_ordering_record(
    triple: &str,
    weak: bool,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let raw = harness::cas_raw(triple, U64, harness::U64_PAIR, const_args);
    if weak {
        generate_raw(weak_raw(raw))
    } else {
        generate_raw(raw)
    }
}

fn check_valid_cas_orderings_use_seqcst_object_oracle(weak: bool) {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let seqcst = cas_ordering_record(
            triple,
            weak,
            vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
        )
        .expect("SeqCst CAS generation succeeds");
        for [success, failure] in valid_cas_ordering_pairs() {
            let candidate = cas_ordering_record(triple, weak, vec![success, failure])
                .expect("valid CAS ordering generation succeeds");
            assert_eq!(
                text(&candidate),
                text(&seqcst),
                "{triple} weak={weak} CAS ordering pair ({success}, {failure}) does not use the SeqCst CAS implementation"
            );
        }
    }
}

fn check_valid_cas_orderings_match_seqcst_object_oracle() {
    check_valid_cas_orderings_use_seqcst_object_oracle(false);
    check_valid_cas_orderings_use_seqcst_object_oracle(true);
}

fn invalid_cas_ordering_shapes() -> Vec<Vec<u128>> {
    let mut invalid = Vec::new();
    for success in [4, 5, 6, 8, u128::MAX] {
        invalid.push(vec![success, ATOMIC_ORDERING_SEQ_CST]);
    }
    for failure in [
        ATOMIC_ORDERING_RELEASE,
        ATOMIC_ORDERING_ACQ_REL,
        4,
        5,
        6,
        8,
        u128::MAX,
    ] {
        invalid.push(vec![ATOMIC_ORDERING_SEQ_CST, failure]);
    }
    invalid.extend([
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST, 0],
    ]);
    invalid
}

fn assert_invalid_cas_ordering_is_typed_refusal(weak: bool, index: usize, const_args: Vec<u128>) {
    assert_eq!(
        cas_ordering_record(X86_64_LINUX, weak, const_args)
            .expect_err("an invalid CAS ordering or shape is refused")
            .name(),
        "atomics",
        "weak={weak} invalid CAS ordering case {index}"
    );
}

fn check_invalid_cas_ordering_bits_are_typed_refusals() {
    for weak in [false, true] {
        for (index, const_args) in invalid_cas_ordering_shapes().into_iter().enumerate() {
            assert_invalid_cas_ordering_is_typed_refusal(weak, index, const_args);
        }
    }
}

pub(super) fn check_cas_orderings() {
    check_valid_cas_orderings_match_seqcst_object_oracle();
    check_invalid_cas_ordering_bits_are_typed_refusals();
}
