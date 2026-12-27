use instance::body::BodyKind;
use instance::layout::{LayoutId, Repr, Scalar};

use super::*;

fn exact_cas_type_arg(expected_name: &str, block: &instance::mir::Block) -> Option<LayoutId> {
    let TerminatorKind::Call {
        callee:
            Callee::Intrinsic {
                name,
                type_args,
                const_args,
            },
        ..
    } = &block.terminator.kind
    else {
        return None;
    };
    if name != expected_name
        || const_args.as_slice() != [ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST]
    {
        return None;
    }
    let [value_layout]: [LayoutId; 1] = type_args
        .as_slice()
        .try_into()
        .expect("pointer CAS has one type argument");
    Some(value_layout)
}

fn check_pointer_cas_layout(item: &RawInstance, value_layout: LayoutId) {
    let layout = item
        .body
        .layouts
        .get(value_layout)
        .expect("the pointer CAS type layout resolves");
    assert_eq!(
        layout.size, 8,
        "pointer CAS value layout is not pointer-sized"
    );
    assert!(
        matches!(layout.repr, Repr::Scalar(Scalar::Pointer)),
        "pointer CAS value layout is not a scalar pointer: {:?}",
        layout.repr
    );
    let pointee = layout
        .pointee
        .and_then(|pointee| item.body.layouts.get(pointee))
        .expect("pointer CAS value layout has a pointee layout");
    assert!(
        matches!(
            pointee.repr,
            Repr::Scalar(Scalar::Int {
                bits: 64,
                signed: false
            })
        ),
        "pointer CAS pointee is not the pinned u64 layout: {:?}",
        pointee.repr
    );
}

fn exact_pointer_cas_count(expected_name: &str, item: &RawInstance) -> usize {
    let BodyKind::Function(code) = &item.body.kind else {
        return 0;
    };
    let mut count = 0;
    for value_layout in code
        .blocks
        .iter()
        .filter_map(|block| exact_cas_type_arg(expected_name, block))
    {
        check_pointer_cas_layout(item, value_layout);
        count += 1;
    }
    count
}

fn check_direct_atomic_pointer_cas_projection() {
    let source = r"
        #![feature(core_intrinsics)]
        use core::intrinsics::{AtomicOrdering, atomic_cxchg};

        #[unsafe(no_mangle)]
        pub unsafe fn cas_pointer(
            value: *mut *mut u64,
            old: *mut u64,
            next: *mut u64,
        ) -> (*mut u64, bool) {
            unsafe {
                atomic_cxchg::<*mut u64, { AtomicOrdering::SeqCst }, { AtomicOrdering::SeqCst }>(
                    value, old, next,
                )
            }
        }
    ";
    let projected = compile_and_project(
        source,
        &["-Copt-level=3", "--crate-name", "reference_1_100"],
    )
    .expect("direct atomic pointer projection succeeds");
    let body = projected
        .iter()
        .find(|item| item.body.symbol == "cas_pointer")
        .expect("the direct pointer CAS body is projected");
    assert_eq!(
        exact_pointer_cas_count("atomic_cxchg", body),
        1,
        "the direct pointer CAS body does not contain exactly one exact intrinsic"
    );
}

fn check_atomic_pointer_cas_projection() {
    let source = r"
        use std::sync::atomic::{AtomicPtr, Ordering};

        #[unsafe(no_mangle)]
        pub fn cas_pointer(
            value: &AtomicPtr<u64>,
            old: *mut u64,
            next: *mut u64,
        ) -> Result<*mut u64, *mut u64> {
            value.compare_exchange(old, next, Ordering::SeqCst, Ordering::SeqCst)
        }
    ";
    let projected = compile_and_project(source, &["-Copt-level=3"])
        .expect("atomic pointer projection succeeds");
    let matched = projected
        .iter()
        .map(|item| exact_pointer_cas_count("atomic_cxchg", item))
        .sum::<usize>();
    assert!(
        matched > 0,
        "no atomic_cxchg intrinsic was projected for AtomicPtr"
    );
}

fn check_direct_atomic_weak_pointer_cas_projection() {
    let source = r"
        #![feature(core_intrinsics)]
        use core::intrinsics::{AtomicOrdering, atomic_cxchgweak};

        #[unsafe(no_mangle)]
        pub unsafe fn weak_cas_pointer(
            value: *mut *mut u64,
            old: *mut u64,
            next: *mut u64,
        ) -> (*mut u64, bool) {
            unsafe {
                atomic_cxchgweak::<*mut u64, { AtomicOrdering::SeqCst }, { AtomicOrdering::SeqCst }>(
                    value, old, next,
                )
            }
        }
    ";
    let projected = compile_and_project(
        source,
        &["-Copt-level=3", "--crate-name", "reference_1_100"],
    )
    .expect("direct atomic weak pointer projection succeeds");
    let body = projected
        .iter()
        .find(|item| item.body.symbol == "weak_cas_pointer")
        .expect("the direct weak pointer CAS body is projected");
    assert_eq!(
        exact_pointer_cas_count("atomic_cxchgweak", body),
        1,
        "the direct weak pointer CAS body does not contain exactly one exact intrinsic"
    );
}

fn intrinsic_shape(block: &instance::mir::Block) -> Option<(&str, &[u128])> {
    let TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name, const_args, ..
        },
        ..
    } = &block.terminator.kind
    else {
        return None;
    };
    Some((name.as_str(), const_args.as_slice()))
}

fn assert_projected_ordering(found: &[(&str, &[u128])], name: &str, args: &[u128]) {
    assert!(
        found
            .iter()
            .any(|(found_name, found_args)| *found_name == name && *found_args == args),
        "SeqCst {name} is not projected with exact ordering constants: {found:?}"
    );
}

pub(super) fn check_atomic_seqcst_intrinsic_projection() {
    let source = r"
        use std::sync::atomic::{AtomicI64, AtomicU64, Ordering, fence};

        #[unsafe(no_mangle)]
        pub fn load_atomic(value: &AtomicU64) -> u64 {
            value.load(Ordering::SeqCst)
        }

        #[unsafe(no_mangle)]
        pub fn store_atomic(value: &AtomicU64, next: u64) {
            value.store(next, Ordering::SeqCst)
        }

        #[unsafe(no_mangle)]
        pub fn fence_atomic() {
            fence(Ordering::SeqCst);
        }

        macro_rules! rmw {
            ($name:ident, $method:ident, $atomic:ty, $value:ty) => {
                #[unsafe(no_mangle)]
                pub fn $name(value: &$atomic, next: $value) -> $value {
                    value.$method(next, Ordering::SeqCst)
                }
            };
        }
        rmw!(swap_atomic, swap, AtomicU64, u64);
        rmw!(add_atomic, fetch_add, AtomicU64, u64);
        rmw!(sub_atomic, fetch_sub, AtomicU64, u64);
        rmw!(and_atomic, fetch_and, AtomicU64, u64);
        rmw!(or_atomic, fetch_or, AtomicU64, u64);
        rmw!(xor_atomic, fetch_xor, AtomicU64, u64);
        rmw!(nand_atomic, fetch_nand, AtomicU64, u64);
        rmw!(umax_atomic, fetch_max, AtomicU64, u64);
        rmw!(umin_atomic, fetch_min, AtomicU64, u64);
        rmw!(smax_atomic, fetch_max, AtomicI64, i64);
        rmw!(smin_atomic, fetch_min, AtomicI64, i64);
        #[unsafe(no_mangle)]
        pub fn cas_atomic(value: &AtomicU64, old: u64, next: u64) -> Result<u64, u64> {
            value.compare_exchange(old, next, Ordering::SeqCst, Ordering::SeqCst)
        }
        #[unsafe(no_mangle)]
        pub fn weak_cas_atomic(value: &AtomicU64, old: u64, next: u64) -> Result<u64, u64> {
            value.compare_exchange_weak(old, next, Ordering::SeqCst, Ordering::SeqCst)
        }
    ";
    let projected =
        compile_and_project(source, &["-Copt-level=3"]).expect("atomic projection succeeds");
    let found: Vec<_> = projected
        .iter()
        .filter_map(|item| match &item.body.kind {
            BodyKind::Function(code) => Some(code),
            _ => None,
        })
        .flat_map(|code| &code.blocks)
        .filter_map(intrinsic_shape)
        .collect();
    let seq = ATOMIC_ORDERING_SEQ_CST;
    assert_projected_ordering(&found, "atomic_load", &[ATOMIC_ORDERING_SEQ_CST, 0]);
    assert_projected_ordering(&found, "atomic_store", &[ATOMIC_ORDERING_SEQ_CST, 0]);
    assert_projected_ordering(&found, "atomic_fence", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_xchg", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_xadd", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_xsub", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_and", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_or", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_xor", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_nand", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_umax", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_umin", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_max", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_min", &[ATOMIC_ORDERING_SEQ_CST]);
    assert_projected_ordering(&found, "atomic_cxchg", &[seq, seq]);
    assert_projected_ordering(&found, "atomic_cxchgweak", &[seq, seq]);
}

#[test]
fn atomic_pointer_cas_projection() {
    check_atomic_pointer_cas_projection();
}

#[test]
fn direct_atomic_pointer_cas_projection() {
    check_direct_atomic_pointer_cas_projection();
}

#[test]
fn direct_atomic_weak_pointer_cas_projection() {
    check_direct_atomic_weak_pointer_cas_projection();
}
