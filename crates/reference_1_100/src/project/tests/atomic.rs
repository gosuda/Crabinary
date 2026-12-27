use instance::body::BodyKind;
use instance::layout::{LayoutId, Repr, Scalar};

use super::*;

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
    let mut matched = false;
    for item in &projected {
        let BodyKind::Function(code) = &item.body.kind else {
            continue;
        };
        for block in &code.blocks {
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
                continue;
            };
            if name != "atomic_cxchg"
                || const_args.as_slice() != [ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST]
            {
                continue;
            }
            let [value_layout]: [LayoutId; 1] = type_args
                .as_slice()
                .try_into()
                .expect("pointer CAS has one type argument");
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
            matched = true;
        }
    }
    assert!(
        matched,
        "no atomic_cxchg intrinsic was projected for AtomicPtr"
    );
}

#[test]
fn atomic_pointer_cas_projection() {
    check_atomic_pointer_cas_projection();
}
