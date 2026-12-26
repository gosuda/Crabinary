//! In-memory `rustc_driver` round-trip, verifier and detector tests for B5 projection.

use instance::abi::AbiRecords;
use instance::body::{BodyKind, SymbolId, SymbolKind};
use instance::constant::RelocTarget;
use instance::record::{InstanceBody, RawInstance, decode, encode};
use receipt::capability::Owner;
use receipt::digest::Digest;
use receipt::keys::Pin;
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::config::Input;
use rustc_span::FileName;

use super::{ProjectionError, project_unit};
use crate::detect::{SessionOptions, required_capabilities};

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
        self.result = Some(project_unit(tcx, &self.pin));
        Compilation::Stop
    }
}

fn test_pin() -> Pin {
    Pin::new(Digest::of(b"crabinary reference_1_100 b5 test pin"))
}

fn compile_and_project(
    source: &str,
    extra_flags: &[&str],
) -> Result<Vec<RawInstance>, ProjectionError> {
    let sysroot = platform::host::pin_directory();
    let mut args = vec![
        "rustc".to_owned(),
        VIRTUAL_PATH.to_owned(),
        "--crate-type=lib".to_owned(),
        "--edition=2024".to_owned(),
        "--sysroot".to_owned(),
        sysroot.to_string_lossy().into_owned(),
    ];
    for flag in extra_flags {
        args.push((*flag).to_owned());
    }
    let mut probe = ProjectionProbe {
        pin: test_pin(),
        source: source.to_owned(),
        result: None,
    };
    rustc_driver::run_compiler(&args, &mut probe);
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

fn check_extern_weak_imports_are_the_only_weak_references() {
    let source = r#"
        #![feature(linkage)]
        unsafe extern "C" {
            #[linkage = "extern_weak"]
            static extern_weak_import: *const u32;
            #[linkage = "weak_odr"]
            static weak_odr_import: *const u32;
            #[linkage = "weak"]
            static weak_any_import: *const u32;
            #[linkage = "extern_weak"]
            fn extern_weak_import_fn() -> u32;
        }

        #[unsafe(no_mangle)]
        pub unsafe fn use_weak() -> usize {
            unsafe {
                (extern_weak_import as usize)
                    .wrapping_add(weak_odr_import as usize)
                    .wrapping_add(weak_any_import as usize)
                    .wrapping_add(extern_weak_import_fn() as usize)
            }
        }
    "#;
    let projected = compile_and_project(source, &["--crate-name", "reference_1_100"])
        .expect("weak-linkage projection succeeds");
    let (bodies, _) = verify_all(projected);
    for (name, weak) in [
        ("extern_weak_import", true),
        ("weak_odr_import", false),
        ("weak_any_import", false),
    ] {
        let symbol = bodies
            .iter()
            .flat_map(|body| body.body().symbols.iter())
            .find(|symbol| symbol.name == name)
            .unwrap_or_else(|| panic!("the {name} symbol is projected"));
        assert_eq!(symbol.kind, SymbolKind::Data);
        assert_eq!(symbol.weak, weak, "unexpected weakness for {name}");
    }
    let function_symbol = bodies
        .iter()
        .flat_map(|body| body.body().symbols.iter())
        .find(|symbol| symbol.name == "extern_weak_import_fn")
        .expect("the extern weak function symbol is projected");
    assert_eq!(function_symbol.kind, SymbolKind::Function);
    assert!(
        !function_symbol.weak,
        "direct foreign function references stay strong"
    );
}

#[test]
fn extern_weak_imports_are_the_only_weak_references() {
    check_extern_weak_imports_are_the_only_weak_references();
}

fn static_allocation(body: &instance::body::Body) -> &instance::constant::Allocation {
    match &body.kind {
        BodyKind::Static(data) => body
            .allocation(data.alloc)
            .expect("the static allocation index resolves"),
        _ => unreachable!("the selected body is a static"),
    }
}

fn check_extern_static_linkage_uses_indirect_slots() {
    let source = r#"
        #![feature(linkage)]
        unsafe extern "C" {
            #[linkage = "extern_weak"]
            static extern_weak_import: *const u32;
        }

        pub struct Indirect(pub &'static *const u32);
        unsafe impl Sync for Indirect {}

        #[unsafe(no_mangle)]
        pub static FIRST: Indirect = Indirect(unsafe { &extern_weak_import });
        #[unsafe(no_mangle)]
        pub static SECOND: Indirect = Indirect(unsafe { &extern_weak_import });
    "#;
    let projected = compile_and_project(source, &["--crate-name", "reference_1_100"])
        .expect("extern-static slot projection succeeds");
    let (bodies, _) = verify_all(projected);
    let mut owners = bodies
        .iter()
        .map(InstanceBody::body)
        .filter(|body| body.symbol.starts_with("_rust_extern_with_linkage_"));
    let owner = owners
        .next()
        .expect("the imported static slot owner is projected");
    assert!(
        owners.next().is_none(),
        "one imported static has one slot owner"
    );
    assert_eq!(owner.linkage, instance::body::Linkage::External);
    assert_eq!(owner.visibility, instance::body::Visibility::Hidden);
    let weak_index = owner
        .symbols
        .iter()
        .position(|symbol| symbol.name == "extern_weak_import")
        .expect("the extern static symbol is projected");
    let weak_id = SymbolId(
        u32::try_from(weak_index).expect("the extern static symbol index fits the schema"),
    );
    assert_eq!(owner.symbols[weak_index].kind, SymbolKind::Data);
    assert!(owner.symbols[weak_index].weak);
    let slot = static_allocation(owner);
    assert_eq!(slot.bytes.len(), 8);
    assert_eq!(slot.align, 8);
    assert!(slot.mutable);
    assert!(
        slot.relocations.iter().any(|relocation| {
            relocation.offset == 0
                && relocation.addend == 0
                && matches!(relocation.target, RelocTarget::Symbol(symbol) if symbol == weak_id)
        }),
        "the imported static slot relocates to the extern static symbol"
    );
    for name in ["FIRST", "SECOND"] {
        let body = bodies
            .iter()
            .map(InstanceBody::body)
            .find(|body| body.symbol == name)
            .unwrap_or_else(|| panic!("the {name} static body is projected"));
        let static_alloc = static_allocation(body);
        let slot_symbol = body
            .symbols
            .iter()
            .find(|symbol| symbol.name == owner.symbol)
            .expect("the static body references the slot owner symbol");
        assert_eq!(slot_symbol.kind, SymbolKind::Data);
        assert!(!slot_symbol.weak);
        assert!(
            static_alloc.relocations.iter().any(|relocation| {
                relocation.offset == 0
                    && relocation.addend == 0
                    && matches!(
                        relocation.target,
                        RelocTarget::Symbol(symbol)
                            if body
                                .symbol_ref(symbol)
                                .is_some_and(|referenced| referenced.name == owner.symbol)
                    )
            }),
            "the {name} initializer targets the shared imported static slot"
        );
    }
}

#[test]
fn extern_static_linkage_uses_indirect_slots() {
    check_extern_static_linkage_uses_indirect_slots();
}
