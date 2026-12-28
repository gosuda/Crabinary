use instance::body::BodyKind;
use instance::layout::{LayoutId, Repr, Scalar};

use projection::{
    assert_projected_cas_orderings, assert_projected_orderings, assert_projected_orderings_in_body,
    body_intrinsics,
};

use super::*;

mod projection;
mod volatile;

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
        &["-Copt-level=3", "--crate-name", "reference_1_101"],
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
        &["-Copt-level=3", "--crate-name", "reference_1_101"],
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

fn exact_rmw_type_args(
    expected_name: &str,
    block: &instance::mir::Block,
) -> Option<(LayoutId, LayoutId)> {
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
    if name != expected_name || const_args.as_slice() != [ATOMIC_ORDERING_SEQ_CST] {
        return None;
    }
    let [value_layout, amount_layout]: [LayoutId; 2] = type_args
        .as_slice()
        .try_into()
        .expect("atomic RMW has two type arguments");
    Some((value_layout, amount_layout))
}

fn check_pointer_rmw_layouts(item: &RawInstance, value_layout: LayoutId, amount_layout: LayoutId) {
    check_pointer_cas_layout(item, value_layout);
    let amount = item
        .body
        .layouts
        .get(amount_layout)
        .expect("the pointer RMW amount layout resolves");
    assert_eq!(amount.size, 8, "pointer RMW amount is not pointer-sized");
    assert!(
        matches!(
            amount.repr,
            Repr::Scalar(Scalar::Int {
                bits: 64,
                signed: false
            })
        ),
        "pointer RMW amount is not the pinned usize-width unsigned layout: {:?}",
        amount.repr
    );
}

fn exact_pointer_rmw_count(expected_name: &str, item: &RawInstance) -> usize {
    let BodyKind::Function(code) = &item.body.kind else {
        return 0;
    };
    let mut count = 0;
    for (value_layout, amount_layout) in code
        .blocks
        .iter()
        .filter_map(|block| exact_rmw_type_args(expected_name, block))
    {
        check_pointer_rmw_layouts(item, value_layout, amount_layout);
        count += 1;
    }
    count
}

fn check_atomic_pointer_rmw_projection() {
    let source = r"
        use std::sync::atomic::{AtomicPtr, Ordering};

        #[unsafe(no_mangle)]
        pub fn add_pointer(value: &AtomicPtr<u64>, amount: usize) -> *mut u64 { value.fetch_byte_add(amount, Ordering::SeqCst) }
        #[unsafe(no_mangle)]
        pub fn sub_pointer(value: &AtomicPtr<u64>, amount: usize) -> *mut u64 { value.fetch_byte_sub(amount, Ordering::SeqCst) }
        #[unsafe(no_mangle)]
        pub fn and_pointer(value: &AtomicPtr<u64>, mask: usize) -> *mut u64 { value.fetch_and(mask, Ordering::SeqCst) }
        #[unsafe(no_mangle)]
        pub fn or_pointer(value: &AtomicPtr<u64>, mask: usize) -> *mut u64 { value.fetch_or(mask, Ordering::SeqCst) }
        #[unsafe(no_mangle)]
        pub fn xor_pointer(value: &AtomicPtr<u64>, mask: usize) -> *mut u64 { value.fetch_xor(mask, Ordering::SeqCst) }
    ";
    let projected = compile_and_project(source, &["-Copt-level=3"])
        .expect("atomic pointer RMW projection succeeds");
    for (symbol, intrinsic) in [
        ("add_pointer", "atomic_xadd"),
        ("sub_pointer", "atomic_xsub"),
        ("and_pointer", "atomic_and"),
        ("or_pointer", "atomic_or"),
        ("xor_pointer", "atomic_xor"),
    ] {
        let body = projected
            .iter()
            .find(|item| item.body.symbol == symbol)
            .unwrap_or_else(|| panic!("the {symbol} body is projected"));
        assert_eq!(
            exact_pointer_rmw_count(intrinsic, body),
            1,
            "the {symbol} body does not contain exactly one exact pointer RMW intrinsic"
        );
    }
}

pub(super) fn check_atomic_seqcst_intrinsic_projection() {
    let source = r"
        use std::sync::atomic::{AtomicI64, AtomicU64, Ordering, compiler_fence, fence};

        #[unsafe(no_mangle)]
        pub fn load_atomic(value: &AtomicU64) -> u64 {
            value.load(Ordering::SeqCst) ^ value.load(Ordering::Acquire) ^ value.load(Ordering::Relaxed)
        }

        #[unsafe(no_mangle)]
        pub fn store_atomic(value: &AtomicU64, next: u64) {
            value.store(next, Ordering::SeqCst); value.store(next, Ordering::Release); value.store(next, Ordering::Relaxed)
        }

        #[unsafe(no_mangle)]
        pub fn fence_atomic() {
            fence(Ordering::SeqCst); compiler_fence(Ordering::SeqCst);
        }

        macro_rules! rmw {
            ($name:ident, $method:ident, $atomic:ty, $value:ty) => {
                #[unsafe(no_mangle)]
                pub fn $name(value: &$atomic, next: $value) -> $value {
                    value.$method(next, Ordering::SeqCst)
                }
            };
        }
        #[unsafe(no_mangle)] pub fn swap_atomic(value: &AtomicU64, next: u64) -> u64 { value.swap(next, Ordering::SeqCst) ^ value.swap(next, Ordering::AcqRel) ^ value.swap(next, Ordering::Release) ^ value.swap(next, Ordering::Acquire) ^ value.swap(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn add_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_add(next, Ordering::SeqCst) ^ value.fetch_add(next, Ordering::AcqRel) ^ value.fetch_add(next, Ordering::Release) ^ value.fetch_add(next, Ordering::Acquire) ^ value.fetch_add(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn sub_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_sub(next, Ordering::SeqCst) ^ value.fetch_sub(next, Ordering::AcqRel) ^ value.fetch_sub(next, Ordering::Release) ^ value.fetch_sub(next, Ordering::Acquire) ^ value.fetch_sub(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn and_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_and(next, Ordering::SeqCst) ^ value.fetch_and(next, Ordering::AcqRel) ^ value.fetch_and(next, Ordering::Release) ^ value.fetch_and(next, Ordering::Acquire) ^ value.fetch_and(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn or_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_or(next, Ordering::SeqCst) ^ value.fetch_or(next, Ordering::AcqRel) ^ value.fetch_or(next, Ordering::Release) ^ value.fetch_or(next, Ordering::Acquire) ^ value.fetch_or(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn xor_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_xor(next, Ordering::SeqCst) ^ value.fetch_xor(next, Ordering::AcqRel) ^ value.fetch_xor(next, Ordering::Release) ^ value.fetch_xor(next, Ordering::Acquire) ^ value.fetch_xor(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn nand_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_nand(next, Ordering::SeqCst) ^ value.fetch_nand(next, Ordering::AcqRel) ^ value.fetch_nand(next, Ordering::Release) ^ value.fetch_nand(next, Ordering::Acquire) ^ value.fetch_nand(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn umax_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_max(next, Ordering::SeqCst) ^ value.fetch_max(next, Ordering::AcqRel) ^ value.fetch_max(next, Ordering::Release) ^ value.fetch_max(next, Ordering::Acquire) ^ value.fetch_max(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn umin_atomic(value: &AtomicU64, next: u64) -> u64 { value.fetch_min(next, Ordering::SeqCst) ^ value.fetch_min(next, Ordering::AcqRel) ^ value.fetch_min(next, Ordering::Release) ^ value.fetch_min(next, Ordering::Acquire) ^ value.fetch_min(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn smax_atomic(value: &AtomicI64, next: i64) -> i64 { value.fetch_max(next, Ordering::SeqCst) ^ value.fetch_max(next, Ordering::AcqRel) ^ value.fetch_max(next, Ordering::Release) ^ value.fetch_max(next, Ordering::Acquire) ^ value.fetch_max(next, Ordering::Relaxed) }
        #[unsafe(no_mangle)] pub fn smin_atomic(value: &AtomicI64, next: i64) -> i64 { value.fetch_min(next, Ordering::SeqCst) ^ value.fetch_min(next, Ordering::AcqRel) ^ value.fetch_min(next, Ordering::Release) ^ value.fetch_min(next, Ordering::Acquire) ^ value.fetch_min(next, Ordering::Relaxed) }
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
    let found: Vec<_> = projected.iter().flat_map(body_intrinsics).collect();
    assert_projected_orderings(
        &found,
        "atomic_load",
        &[
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELAXED,
        ],
        &[0],
    );
    assert_projected_orderings(
        &found,
        "atomic_store",
        &[
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_RELAXED,
        ],
        &[0],
    );
    let rmw_orderings = [
        ATOMIC_ORDERING_SEQ_CST,
        ATOMIC_ORDERING_ACQ_REL,
        ATOMIC_ORDERING_RELEASE,
        ATOMIC_ORDERING_ACQUIRE,
        ATOMIC_ORDERING_RELAXED,
    ];
    assert_projected_orderings(&found, "atomic_fence", &rmw_orderings[..4], &[]);
    assert_projected_orderings(&found, "atomic_singlethreadfence", &rmw_orderings[..4], &[]);
    for (symbol, name) in [
        ("swap_atomic", "atomic_xchg"),
        ("add_atomic", "atomic_xadd"),
        ("sub_atomic", "atomic_xsub"),
        ("and_atomic", "atomic_and"),
        ("or_atomic", "atomic_or"),
        ("xor_atomic", "atomic_xor"),
        ("nand_atomic", "atomic_nand"),
        ("umax_atomic", "atomic_umax"),
        ("umin_atomic", "atomic_umin"),
        ("smax_atomic", "atomic_max"),
        ("smin_atomic", "atomic_min"),
    ] {
        assert_projected_orderings_in_body(&found, symbol, name, &rmw_orderings, &[]);
    }
    assert_projected_cas_orderings(&found, "atomic_cxchg");
    assert_projected_cas_orderings(&found, "atomic_cxchgweak");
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

#[test]
fn atomic_pointer_rmw_projection() {
    check_atomic_pointer_rmw_projection();
}

#[test]
fn atomic_volatile_projection() {
    volatile::check_atomic_volatile_projection();
}
