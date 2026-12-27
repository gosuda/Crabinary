//! In-memory `rustc_driver` round-trip, verifier and detector tests for B5 projection.

use instance::abi::AbiRecords;
use instance::body::BodyKind;
use instance::record::{InstanceBody, RawInstance, decode, encode};
use instance::terminator::{ATOMIC_ORDERING_SEQ_CST, Callee, TerminatorKind};
use receipt::capability::Owner;
use receipt::digest::Digest;
use receipt::keys::Pin;
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::config::Input;
use rustc_span::FileName;

use super::{ProjectionError, project_unit, synthesize_allocator_shims, synthesize_entry_shim};
use crate::detect::{SessionOptions, intrinsic_capability, required_capabilities};

mod atomic;
mod weak_linkage;

const VIRTUAL_PATH: &str = "virtual_b5_input.rs";

struct ProjectionProbe {
    pin: Pin,
    source: String,
    result: Option<Result<Vec<RawInstance>, ProjectionError>>,
}

impl Callbacks for ProjectionProbe {
    fn config(&mut self, config: &mut Config) {
        config.input = Input::Str {
            name: FileName::Custom(VIRTUAL_PATH.to_owned()),
            input: self.source.clone(),
        };
    }

    fn after_analysis(&mut self, _compiler: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        self.result = Some(project_all_items(tcx, &self.pin));
        Compilation::Stop
    }
}

fn project_all_items(tcx: TyCtxt<'_>, pin: &Pin) -> Result<Vec<RawInstance>, ProjectionError> {
    let mut items = project_unit(tcx, pin)?;
    if let Some(entry) = synthesize_entry_shim(tcx, pin)? {
        items.push(entry);
    }
    items.extend(synthesize_allocator_shims(tcx, pin)?);
    Ok(items)
}

fn test_pin() -> Pin {
    Pin::new(Digest::of(b"crabinary reference_1_100 b5 test pin"))
}

fn compile_and_project(
    source: &str,
    extra_flags: &[&str],
) -> Result<Vec<RawInstance>, ProjectionError> {
    let sysroot = platform::host::pin_directory();
    let explicit_crate_type = extra_flags
        .iter()
        .any(|flag| flag.starts_with("--crate-type"));
    let mut args = vec![
        "rustc".to_owned(),
        VIRTUAL_PATH.to_owned(),
        "--edition=2024".to_owned(),
        "--sysroot".to_owned(),
        sysroot.to_string_lossy().into_owned(),
    ];
    if !explicit_crate_type {
        args.push("--crate-type=lib".to_owned());
    }
    for flag in extra_flags {
        args.push((*flag).to_owned());
    }
    let mut probe = ProjectionProbe {
        pin: test_pin(),
        source: source.to_owned(),
        result: None,
    };
    rustc_driver::compiler_entrypoint(&args, &mut probe);
    probe.result.expect("compiler completed analysis")
}

fn verify_all(raw_items: Vec<RawInstance>) -> (Vec<InstanceBody>, Vec<AbiRecords>) {
    let pin = test_pin();
    let mut bodies = Vec::with_capacity(raw_items.len());
    let mut abis = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let raw_bytes = raw.encode();
        let decoded_raw = RawInstance::decode(&raw_bytes).expect("raw wire round-trip succeeds");
        assert_eq!(decoded_raw, raw);
        let (body, records) = decode(&raw_bytes, &pin).expect("projected B5 instance verifies");
        let verified_bytes = encode(&body, &records, pin);
        assert_eq!(verified_bytes, raw_bytes);
        bodies.push(body);
        abis.push(records);
    }
    (bodies, abis)
}

fn check_scalars_aggregates_enums_and_statics_verify_and_round_trip() {
    let source = r#"
        pub static COUNTER_SEED: u64 = 42;
        pub static GREETING: &str = "crabinary";

        #[repr(C)]
        pub union WordOrBytes {
            pub word: u32,
            pub bytes: [u8; 4],
        }

        pub enum Outcome {
            Empty,
            Pair(u32, u64),
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn compute(a: u32, b: u32) -> u64 {
            let item = Outcome::Pair(a.wrapping_add(b), COUNTER_SEED);
            let u = WordOrBytes { word: a };
            let head = unsafe { u.word };
            match item {
                Outcome::Empty => u64::from(head),
                Outcome::Pair(x, y) => u64::from(x) + y + (GREETING.len() as u64),
            }
        }
    "#;
    let projected = compile_and_project(source, &["-Cpanic=abort"]).expect("projection succeeds");
    assert!(projected.len() >= 2);
    let has_static = projected
        .iter()
        .any(|item| matches!(item.body.kind, BodyKind::Static(_)));
    let has_fn = projected.iter().any(|item| {
        item.body.symbol == "compute" && matches!(item.body.kind, BodyKind::Function(_))
    });
    assert!(has_static);
    assert!(has_fn);
    let (bodies, abis) = verify_all(projected);
    assert_eq!(bodies.len(), abis.len());
}

#[test]
fn scalars_aggregates_enums_and_statics_verify_and_round_trip() {
    check_scalars_aggregates_enums_and_statics_verify_and_round_trip();
}

fn check_closures_fn_pointers_track_caller_and_unsizing_verify() {
    let source = r"
        pub trait Metric {
            fn score(&self, scale: u32) -> u32;
        }

        pub struct Sample(pub u32);

        impl Metric for Sample {
            fn score(&self, scale: u32) -> u32 {
                self.0.saturating_mul(scale)
            }
        }

        fn double(v: u32) -> u32 {
            v * 2
        }

        #[track_caller]
        pub fn tracked_index(slice: &[u32], idx: usize) -> u32 {
            slice[idx]
        }

        pub fn exercise(seed: u32) -> u32 {
            let f: fn(u32) -> u32 = double;
            let c: fn(u32) -> u32 = |x| x + 1;
            let captured = |x: u32| x + seed;
            let arr = [seed, f(seed), c(seed)];
            let slice: &[u32] = &arr;
            let sample = Sample(tracked_index(slice, 1));
            let dyn_metric: &dyn Metric = &sample;
            captured(dyn_metric.score(3))
        }
    ";
    let projected =
        compile_and_project(source, &[]).expect("coercion and closure projection succeeds");
    let (bodies, abis) = verify_all(projected);
    let opts = SessionOptions::with_panic_unwind(vec!["rustc".to_owned()]);
    let caps = required_capabilities(&opts, &bodies, &abis);
    assert!(
        caps.iter()
            .any(|cap| cap.owner() == Owner::Generate && cap.name() == "core")
    );
    assert!(
        caps.iter()
            .any(|cap| cap.owner() == Owner::Generate && cap.name() == "unwind")
    );
}

#[test]
fn closures_fn_pointers_track_caller_and_unsizing_verify() {
    check_closures_fn_pointers_track_caller_and_unsizing_verify();
}

fn check_drops_and_i128_feed_capability_detector() {
    let source = r"
        pub struct Guard(pub u64);

        impl Drop for Guard {
            fn drop(&mut self) {
                self.0 = 0;
            }
        }

        pub fn run_drop_and_wide_int(x: i128) -> i128 {
            let _guard = Guard(7);
            x.wrapping_add(1)
        }
    ";
    let projected = compile_and_project(source, &[]).expect("drop and i128 projection succeeds");
    let (bodies, abis) = verify_all(projected);
    let opts = SessionOptions::from_args(vec!["rustc".to_owned()]);
    let caps = required_capabilities(&opts, &bodies, &abis);
    assert!(
        caps.iter()
            .any(|cap| cap.owner() == Owner::Generate && cap.name() == "abi-i128")
    );
}

#[test]
fn drops_and_i128_feed_capability_detector() {
    check_drops_and_i128_feed_capability_detector();
}

fn check_inline_asm_reports_inline_asm_capability_error() {
    let source = r#"
        pub unsafe fn spin_nop() {
            unsafe {
                core::arch::asm!("nop", options(nomem, nostack, preserves_flags));
            }
        }
    "#;
    let err = compile_and_project(source, &["-Cpanic=abort"]).expect_err("inline asm is rejected");
    assert_eq!(err.capability().owner(), Owner::Generate);
    assert_eq!(err.capability().name(), "inline-asm");
}

#[test]
fn inline_asm_reports_inline_asm_capability_error() {
    check_inline_asm_reports_inline_asm_capability_error();
}

fn check_executable_entry_and_allocator_shims_verify() {
    let source = r"
        fn main() {
            drop(Box::new(42u64));
        }
    ";
    let projected = compile_and_project(source, &["--crate-type=bin", "-Cpanic=abort"])
        .expect("binary projection succeeds");
    assert!(projected.iter().any(|item| item.body.symbol == "main"));
    assert!(
        projected
            .iter()
            .any(|item| item.body.symbol.contains("__rust_alloc"))
    );
    let (bodies, abis) = verify_all(projected);
    assert_eq!(bodies.len(), abis.len());
}

#[test]
fn executable_entry_and_allocator_shims_verify() {
    check_executable_entry_and_allocator_shims_verify();
}

fn check_catch_unwind_maps_to_unwind_without_unknown_capability() {
    let cap = intrinsic_capability("catch_unwind");
    assert_eq!((cap.owner(), cap.name()), (Owner::Generate, "unwind"));
    let source = r"
        pub fn run_catch(v: u32) -> u32 {
            match std::panic::catch_unwind(|| v.wrapping_add(1)) {
                Ok(out) => out,
                Err(payload) => {
                    core::mem::forget(payload);
                    0
                }
            }
        }
    ";
    let projected =
        compile_and_project(source, &["-Cpanic=unwind"]).expect("catch_unwind projects");
    let (bodies, abis) = verify_all(projected);
    let opts = SessionOptions::with_panic_unwind(vec!["rustc".to_owned()]);
    let caps = required_capabilities(&opts, &bodies, &abis);
    assert!(caps.iter().all(|item| item.name() != "unknown"), "{caps:?}");
    assert!(caps.iter().any(|item| item.name() == "unwind"));
}

#[test]
fn catch_unwind_maps_to_unwind_without_unknown_capability() {
    check_catch_unwind_maps_to_unwind_without_unknown_capability();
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

fn check_atomic_seqcst_intrinsic_projection() {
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
fn atomic_seqcst_intrinsic_projection() {
    check_atomic_seqcst_intrinsic_projection();
}
