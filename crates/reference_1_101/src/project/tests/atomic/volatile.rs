use instance::terminator::{
    ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED, ATOMIC_ORDERING_RELEASE,
    ATOMIC_ORDERING_SEQ_CST,
};

use super::super::compile_and_project;
use super::projection::{assert_projected_orderings, body_intrinsics};

pub(super) fn check_atomic_volatile_projection() {
    let source = r"
        #![feature(atomic_volatile)]
        use std::sync::atomic::{AtomicU64, Ordering};

        #[unsafe(no_mangle)]
        pub unsafe fn load_volatile_atomic(value: *const AtomicU64) -> u64 {
            unsafe {
                value.load_volatile(Ordering::SeqCst)
                    ^ value.load_volatile(Ordering::Acquire)
                    ^ value.load_volatile(Ordering::Relaxed)
            }
        }

        #[unsafe(no_mangle)]
        pub unsafe fn store_volatile_atomic(value: *mut AtomicU64, next: u64) {
            unsafe {
                value.store_volatile(next, Ordering::SeqCst);
                value.store_volatile(next, Ordering::Release);
                value.store_volatile(next, Ordering::Relaxed);
            }
        }
    ";
    let projected = compile_and_project(
        source,
        &["-Copt-level=3", "--crate-name", "reference_1_101"],
    )
    .expect("atomic volatile projection succeeds");
    let found: Vec<_> = projected.iter().flat_map(body_intrinsics).collect();
    assert_projected_orderings(
        &found,
        "atomic_load",
        &[
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELAXED,
        ],
        &[1],
    );
    assert_projected_orderings(
        &found,
        "atomic_store",
        &[
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_RELAXED,
        ],
        &[1],
    );
}
