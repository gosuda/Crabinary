use instance::terminator::ATOMIC_ORDERING_RELAXED;

use super::super::*;
use super::harness;

fn rename_to_weak(mut raw: RawInstance) -> RawInstance {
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

fn weak_integer_raw(triple: &str) -> RawInstance {
    rename_to_weak(harness::cas_raw(
        triple,
        U64,
        harness::U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    ))
}

fn weak_pointer_raw(triple: &str) -> RawInstance {
    rename_to_weak(harness::exact_pointer_raw(triple))
}

fn strong_integer_raw(triple: &str) -> RawInstance {
    harness::cas_raw(
        triple,
        U64,
        harness::U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    )
}

fn check_weak_cas_uses_strong_refinement() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        for (strong, weak) in [
            (strong_integer_raw(triple), weak_integer_raw(triple)),
            (harness::exact_pointer_raw(triple), weak_pointer_raw(triple)),
        ] {
            let strong = generate_raw(strong).expect("strong CAS generation succeeds");
            let weak = generate_raw(weak).expect("weak CAS generation succeeds");
            assert_eq!(
                text(&weak),
                text(&strong),
                "weak SeqCst CAS does not use the proven strong SeqCst refinement"
            );
        }
    }
}

fn check_malformed_weak_cas_shapes_are_typed_refusals() {
    for const_args in [
        vec![ATOMIC_ORDERING_RELAXED, ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_RELAXED],
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST, 0],
    ] {
        let raw = harness::cas_raw(X86_64_LINUX, U64, harness::U64_PAIR, const_args);
        let raw = rename_to_weak(raw);
        let error = generate_raw(raw).expect_err("a malformed weak CAS ordering is refused");
        assert_eq!(error.name(), "atomics");
    }
}

pub(super) fn check_weak_cas() {
    check_weak_cas_uses_strong_refinement();
    check_malformed_weak_cas_shapes_are_typed_refusals();
}
