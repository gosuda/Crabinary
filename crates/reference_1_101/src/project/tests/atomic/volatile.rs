use instance::terminator::{
    ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED, ATOMIC_ORDERING_RELEASE,
    ATOMIC_ORDERING_SEQ_CST,
};

use super::super::compile_and_project;
use super::projection::{assert_projected_orderings_in_body, body_intrinsics};

pub(super) fn check_atomic_volatile_projection() {
    let source = r"
        #![feature(core_intrinsics)]
        use core::intrinsics::{AtomicOrdering, atomic_load, atomic_store};

        #[unsafe(no_mangle)]
        pub unsafe fn load_volatile_atomic(value: *const u64) -> u64 {
            unsafe {
                atomic_load::<u64, { AtomicOrdering::SeqCst }, true>(value)
                    ^ atomic_load::<u64, { AtomicOrdering::Acquire }, true>(value)
                    ^ atomic_load::<u64, { AtomicOrdering::Relaxed }, true>(value)
            }
        }

        #[unsafe(no_mangle)]
        pub unsafe fn store_volatile_atomic(value: *mut u64, next: u64) {
            unsafe {
                atomic_store::<u64, { AtomicOrdering::SeqCst }, true>(value, next);
                atomic_store::<u64, { AtomicOrdering::Release }, true>(value, next);
                atomic_store::<u64, { AtomicOrdering::Relaxed }, true>(value, next);
            }
        }
    ";
    let projected = compile_and_project(
        source,
        &["-Copt-level=3", "--crate-name", "reference_1_101"],
    )
    .expect("atomic volatile projection succeeds");
    let found: Vec<_> = projected.iter().flat_map(body_intrinsics).collect();
    assert_projected_orderings_in_body(
        &found,
        "load_volatile_atomic",
        "atomic_load",
        &[
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELAXED,
        ],
        &[1],
    );
    assert_projected_orderings_in_body(
        &found,
        "store_volatile_atomic",
        "atomic_store",
        &[
            ATOMIC_ORDERING_SEQ_CST,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_RELAXED,
        ],
        &[1],
    );
}
