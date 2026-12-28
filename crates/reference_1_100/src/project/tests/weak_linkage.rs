use instance::body::{BodyKind, SymbolId, SymbolKind};
use instance::constant::RelocTarget;
use instance::record::InstanceBody;

use super::*;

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
