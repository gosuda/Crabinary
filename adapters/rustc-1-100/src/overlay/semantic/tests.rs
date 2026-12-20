use crabinary_engine::adapter::{
    AdapterResponse, CompletionPayload, HoverPayload, InspectOverlayRequest, LocationsPayload,
    OverlayQuery, RenamePayload, SEMANTIC_TOKEN_TYPES, SemanticTokensPayload, SnapshotHash,
};
use crabinary_engine::error::CrabinaryError;

use crate::overlay::OverlaySessionState;
use crate::tests::{TEST_COMPILER_LOCK, TempTestDir, empty_str_list, saved_disk};

fn session(
    text: &'static str,
) -> impl FnMut(OverlayQuery<'static>) -> Result<Vec<u8>, CrabinaryError> {
    let tmp = TempTestDir::new("semantic-contract");
    tmp.write("src/lib.rs", text);
    let mut state = OverlaySessionState::default();
    let mut request_id = 0;
    move |query| {
        request_id += 1;
        let req = InspectOverlayRequest {
            request_id,
            session_id: 1,
            document_generation: 1,
            base: saved_disk(1),
            overlay_hash: SnapshotHash::hash_bytes(text.as_bytes()),
            workspace_root: tmp.path().to_str().unwrap(),
            document_path: "src/lib.rs",
            document_version: 1,
            document_text: text,
            trusted: true,
            rustc_args: empty_str_list(),
            query,
        };
        let response = {
            let _guard = TEST_COMPILER_LOCK.lock().unwrap();
            state.inspect_overlay(&req)?
        };
        let AdapterResponse::OverlayResult {
            complete,
            diagnostics,
            payload,
            ..
        } = response
        else {
            panic!("expected overlay result");
        };
        assert!(complete, "{diagnostics:?}");
        Ok(payload)
    }
}

const MACROS: &str = "
mod a { pub fn x() -> u32 { 1 } }
mod b { pub const x: u32 = 2; }
mod c { pub fn x() -> u32 { 3 } }
fn bool() {}
macro_rules! both { ($i:ident) => { a::$i() + b::$i } }
macro_rules! two { ($i:ident) => { a::$i() + c::$i() } }
macro_rules! same { ($i:ident) => { a::$i() + a::$i() } }
macro_rules! roles { ($i:ident) => {{ let _: Option<$i> = None; $i(); }} }
pub fn f() -> u32 { roles!(bool); both!(x) + two!(x) + same!(x) + a::x() }
";

fn offset(text: &str, prefix: &str) -> u32 {
    u32::try_from(text.find(prefix).unwrap() + prefix.len()).unwrap()
}

#[test]
fn contract_navigation_requires_a_unique_macro_argument_meaning() {
    let mut ask = session(MACROS);
    for prefix in ["same!(", "same!(x) + a::"] {
        let byte_offset = offset(MACROS, prefix);
        let def = ask(OverlayQuery::Definition { byte_offset }).unwrap();
        let locations = LocationsPayload::from_payload_bytes(&def).unwrap().0;
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].byte_start, offset(MACROS, "mod a { pub fn "));
        let hover = ask(OverlayQuery::Hover { byte_offset }).unwrap();
        let hover = HoverPayload::from_payload_bytes(&hover).unwrap();
        assert_eq!(hover.span.unwrap().byte_start, byte_offset);
        assert!(hover.contents.unwrap().contains("fn x"));
    }
    for prefix in ["both!(", "two!(", "roles!("] {
        let byte_offset = offset(MACROS, prefix);
        let def = ask(OverlayQuery::Definition { byte_offset }).unwrap();
        let hover = ask(OverlayQuery::Hover { byte_offset }).unwrap();
        assert_eq!(
            (
                LocationsPayload::from_payload_bytes(&def).unwrap(),
                HoverPayload::from_payload_bytes(&hover).unwrap()
            ),
            (LocationsPayload::default(), HoverPayload::default()),
            "{prefix}"
        );
    }
}

#[test]
fn contract_tokens_omit_conflicts_but_coalesce_identical_substitutions() {
    let mut ask = session(MACROS);
    let payload = ask(OverlayQuery::SemanticTokens).unwrap();
    let tokens = SemanticTokensPayload::from_payload_bytes(&payload)
        .unwrap()
        .0;
    for prefix in ["same!(", "same!(x) + a::", "both!(", "two!(", "roles!("] {
        let start = offset(MACROS, prefix);
        let roles: Vec<_> = tokens
            .iter()
            .filter(|t| t.byte_start <= start && start < t.byte_start + t.byte_len)
            .map(|t| SEMANTIC_TOKEN_TYPES[usize::try_from(t.token_type).unwrap()])
            .collect();
        if matches!(prefix, "same!(" | "same!(x) + a::") {
            assert_eq!(roles, ["function"], "{prefix}");
        } else {
            assert!(roles.is_empty(), "{prefix}: {roles:?}");
        }
    }
}

#[test]
fn contract_shared_macro_site_blocks_references_and_rename_from_either_end() {
    let mut ask = session(MACROS);
    for prefix in [
        "roles!(",
        "\nfn ",
        "both!(",
        "mod a { pub fn ",
        "mod b { pub const ",
        "mod c { pub fn ",
    ] {
        let byte_offset = offset(MACROS, prefix);
        assert!(
            matches!(
                ask(OverlayQuery::References { byte_offset }),
                Err(CrabinaryError::InvalidInput { .. })
            ),
            "{prefix}"
        );
        let rename = ask(OverlayQuery::Rename {
            byte_offset,
            new_name: "changed",
        })
        .unwrap();
        let rename = RenamePayload::from_payload_bytes(&rename).unwrap();
        assert!(
            rename.edits.is_empty() && rename.refusal_reason.is_some(),
            "{prefix}"
        );
    }
}

#[test]
fn boundary_field_and_path_substitutions_cannot_share_a_source_answer() {
    let text = "struct S { x: u8, y: u8, bool: bool }
        fn x() -> u8 { 1 }
        macro_rules! m { ($s:ident,$i:ident) => { $s.$i + $i() } }
        macro_rules! rev { ($s:ident,$i:ident) => { $i() + $s.$i } }
        macro_rules! typed { ($s:ident,$i:ident) => {{ let _: $i = $s.$i; }} }
        fn f(s: S) -> u8 { typed!(s,bool); m!(s,x) + rev!(s,x) + x() }
        fn other(y: u8, s: S) -> u8 { y + s.y }";
    let mut ask = session(text);
    let tokens =
        SemanticTokensPayload::from_payload_bytes(&ask(OverlayQuery::SemanticTokens).unwrap())
            .unwrap()
            .0;
    let direct = offset(text, "rev!(s,x) + ");
    let declaration = offset(text, "fn ");
    let def = ask(OverlayQuery::Definition {
        byte_offset: direct,
    })
    .unwrap();
    assert_eq!(
        LocationsPayload::from_payload_bytes(&def).unwrap().0[0].byte_start,
        declaration
    );
    let hover = ask(OverlayQuery::Hover {
        byte_offset: direct,
    })
    .unwrap();
    assert!(
        HoverPayload::from_payload_bytes(&hover)
            .unwrap()
            .contents
            .unwrap()
            .contains("fn x")
    );
    assert!(tokens.iter().any(|t| t.byte_start == direct
        && SEMANTIC_TOKEN_TYPES[usize::try_from(t.token_type).unwrap()] == "function"));

    let local = offset(text, "fn other(");
    let expected = [local, offset(text, "fn other(y: u8, s: S) -> u8 { ")];
    let refs = ask(OverlayQuery::References { byte_offset: local }).unwrap();
    let refs = LocationsPayload::from_payload_bytes(&refs).unwrap();
    assert_eq!(
        refs.0
            .iter()
            .map(|span| span.byte_start)
            .collect::<Vec<_>>(),
        expected
    );
    let rename = ask(OverlayQuery::Rename {
        byte_offset: local,
        new_name: "value",
    })
    .unwrap();
    let rename = RenamePayload::from_payload_bytes(&rename).unwrap();
    assert!(rename.refusal_reason.is_none());
    assert_eq!(
        rename
            .edits
            .iter()
            .map(|edit| edit.byte_start)
            .collect::<Vec<_>>(),
        expected
    );

    for byte_offset in [
        declaration,
        direct,
        offset(text, "m!(s,"),
        offset(text, "rev!(s,"),
    ] {
        assert!(matches!(
            ask(OverlayQuery::References { byte_offset }),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        let rename = ask(OverlayQuery::Rename {
            byte_offset,
            new_name: "changed",
        })
        .unwrap();
        let rename = RenamePayload::from_payload_bytes(&rename).unwrap();
        assert!(rename.edits.is_empty() && rename.refusal_reason.is_some());
    }
    for prefix in ["m!(s,", "rev!(s,", "typed!(s,"] {
        let byte_offset = offset(text, prefix);
        let def = ask(OverlayQuery::Definition { byte_offset }).unwrap();
        let hover = ask(OverlayQuery::Hover { byte_offset }).unwrap();
        assert_eq!(
            LocationsPayload::from_payload_bytes(&def).unwrap(),
            LocationsPayload::default(),
            "{prefix}"
        );
        assert_eq!(
            HoverPayload::from_payload_bytes(&hover).unwrap(),
            HoverPayload::default(),
            "{prefix}"
        );
        assert!(
            !tokens
                .iter()
                .any(|t| t.byte_start <= byte_offset && byte_offset < t.byte_start + t.byte_len),
            "{prefix}"
        );
    }
}

#[test]
fn emission_shorthand_and_independent_uses_cannot_share_a_source_answer() {
    let text = "struct S { x: fn() }
        fn x() {}
        macro_rules! make { ($i:ident) => { (S { $i }, $i()) } }
        macro_rules! reverse { ($i:ident) => { ($i(), S { $i }) } }
        macro_rules! repeat { ($i:ident) => { (S { $i }, S { $i }) } }
        macro_rules! call { ($i:ident) => { $i() } }
        macro_rules! bind { ($i:ident, $s:expr) => {{ let S { $i } = $s; $i() }} }
        macro_rules! first { ($i:ident, $s:expr) => { match $s { S { $i } | S { x: $i } => () } } }
        macro_rules! last { ($i:ident, $s:expr) => { match $s { S { x: $i } | S { $i } => () } } }
        fn f() {
            let _ = make!(x);
            let _ = reverse!(x);
            let _ = repeat!(x);
            call!(x);
            x();
            let direct = S { x };
            bind!(x, direct);
            first!(x, S { x });
            last!(x, S { x });
        }
        fn ordinary(s: S) { let S { x } = s; x(); }";
    let mut ask = session(text);
    let tokens =
        SemanticTokensPayload::from_payload_bytes(&ask(OverlayQuery::SemanticTokens).unwrap())
            .unwrap()
            .0;
    let roles = |start| {
        tokens
            .iter()
            .filter(|t| t.byte_start <= start && start < t.byte_start + t.byte_len)
            .map(|t| SEMANTIC_TOKEN_TYPES[usize::try_from(t.token_type).unwrap()])
            .collect::<Vec<_>>()
    };
    let function = offset(text, "fn ");
    let binding = offset(text, "fn ordinary(s: S) { let S { ");
    for (prefix, target, role) in [
        ("repeat!(", function, "function"),
        ("call!(", function, "function"),
        ("call!(x);\n            ", function, "function"),
        ("let direct = S { ", function, "function"),
        ("fn ordinary(s: S) { let S { ", binding, "variable"),
        ("let S { x } = s; ", binding, "variable"),
    ] {
        let byte_offset = offset(text, prefix);
        let def = ask(OverlayQuery::Definition { byte_offset }).unwrap();
        let locations = LocationsPayload::from_payload_bytes(&def).unwrap().0;
        assert_eq!(locations.len(), 1, "{prefix}");
        assert_eq!(locations[0].byte_start, target, "{prefix}");
        let hover = ask(OverlayQuery::Hover { byte_offset }).unwrap();
        let hover = HoverPayload::from_payload_bytes(&hover).unwrap();
        assert_eq!(hover.span.unwrap().byte_start, byte_offset, "{prefix}");
        assert!(hover.contents.unwrap().contains("fn"), "{prefix}");
        assert_eq!(roles(byte_offset), [role], "{prefix}");
    }

    let conflicts =
        ["make!(", "reverse!(", "bind!(", "first!(", "last!("].map(|prefix| offset(text, prefix));
    for byte_offset in conflicts {
        let def = ask(OverlayQuery::Definition { byte_offset }).unwrap();
        let hover = ask(OverlayQuery::Hover { byte_offset }).unwrap();
        assert_eq!(
            LocationsPayload::from_payload_bytes(&def).unwrap(),
            LocationsPayload::default(),
            "{byte_offset}"
        );
        assert_eq!(
            HoverPayload::from_payload_bytes(&hover).unwrap(),
            HoverPayload::default(),
            "{byte_offset}"
        );
        assert!(roles(byte_offset).is_empty(), "{byte_offset}");
    }
    for byte_offset in conflicts.into_iter().chain([function, binding]) {
        assert!(matches!(
            ask(OverlayQuery::References { byte_offset }),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        let rename = ask(OverlayQuery::Rename {
            byte_offset,
            new_name: "changed",
        })
        .unwrap();
        let rename = RenamePayload::from_payload_bytes(&rename).unwrap();
        assert!(
            rename.edits.is_empty() && rename.refusal_reason.is_some(),
            "{byte_offset}"
        );
    }
}

#[test]
fn pinned_completion_prefers_visible_block_items_to_closure_captures() {
    let text = "fn xray() {}
        fn f() {
            if let Some(x) = Some(1u8) {
                let _ = || { fn x() {} x() };
                let _hoisted = || { x(); fn x() {} };
                let _nested = || { fn x() {} move || x() };
                let _prefix = || { fn x() {} xray() };
                let _constant = || { const x: u16 = 2; x };
                let _type = || { type x = bool; x };
                let _local = || { let x = true; fn x() {} x };
                let _sibling = || { { fn x() {} x(); } x };
                let _item = || { fn inner() { let _ = || xray(); } x };
            }
        }";
    let mut ask = session(text);
    for (prefix, kind, ty) in [
        ("let _ = || { fn x() {} x", Some(3), None),
        ("_hoisted = || { x", Some(3), None),
        ("_nested = || { fn x() {} move || x", Some(3), None),
        ("_prefix = || { fn x() {} x", Some(3), None),
        (
            "_constant = || { const x: u16 = 2; x",
            Some(21),
            Some("u16"),
        ),
        ("_type = || { type x = bool; x", Some(6), Some("u8")),
        (
            "_local = || { let x = true; fn x() {} x",
            Some(6),
            Some("bool"),
        ),
        ("_sibling = || { { fn x() {} x(); } x", Some(6), Some("u8")),
        ("_item = || { fn inner() { let _ = || x", None, None),
    ] {
        let byte_offset = offset(text, prefix);
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let mut matches = completion.items.iter().filter(|item| item.label == "x");
        let Some(kind) = kind else {
            assert!(matches.next().is_none(), "{prefix}");
            assert!(
                completion.items.iter().any(|item| item.label == "xray"),
                "{prefix}"
            );
            continue;
        };
        let item = matches.next().unwrap();
        assert_eq!(item.kind, kind, "{prefix}");
        if let Some(ty) = ty {
            assert_eq!(
                item.detail.as_deref().unwrap().split_whitespace().last(),
                Some(ty),
                "{prefix}"
            );
        }
        assert!(matches.next().is_none(), "{prefix}");
    }
}

#[test]
fn pinned_completion_uses_the_resolved_path_spelling_for_reexports() {
    let text = "mod a { pub fn original() {} }
        mod b { pub use crate::a::original as alias; }
        use crate::a::original as local;
        fn f() { b::alias(); a::original(); local(); }";
    let mut ask = session(text);
    for (prefix, name) in [
        ("b::", "alias"),
        ("b::al", "alias"),
        ("b::alias(); a::", "original"),
        ("a::original(); loc", "local"),
    ] {
        let byte_offset = offset(text, prefix);
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let labels = completion
            .items
            .iter()
            .map(|item| (item.label.as_str(), item.kind))
            .collect::<Vec<_>>();
        assert_eq!(labels, [(name, 3)], "{prefix}");
    }
}

#[test]
fn resolve_completion_block_imports_shadow_captures_only_in_their_value_scope() {
    let text = "fn original() -> u16 { 1 }
        mod api {
            pub fn x() -> i32 { 2 }
            pub type OnlyType = bool;
        }
        fn f(x: u8) {
            let _direct = || { use crate::original as x; x() };
            let _plain = || { use crate::api::x; x() };
            let _group = || {
                xray();
                use crate::{api::{x as xray}, original as x};
                move || x()
            };
            let _local = || { let x = true; use crate::original as x; x };
            let _sibling = || { { use crate::original as x; x(); } x };
            let _type = || { use crate::api::OnlyType as x; x };
            let _raw = || { use crate::original as r#type; r#type() };
        }";
    let mut ask = session(text);
    for (prefix, label, kind, ty) in [
        ("_direct = || { use crate::original as x; x", "x", 3, "u16"),
        ("_plain = || { use crate::api::x; x", "x", 3, "i32"),
        ("_group = || {\n                x", "x", 3, "u16"),
        ("_group = || {\n                x", "xray", 3, "i32"),
        ("move || x", "x", 3, "u16"),
        ("true; use crate::original as x; x", "x", 6, "bool"),
        ("x(); } x", "x", 6, "u8"),
        ("OnlyType as x; x", "x", 6, "u8"),
        ("as r#type; r#ty", "r#type", 3, "u16"),
    ] {
        let byte_offset = offset(text, prefix);
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let mut matches = completion.items.iter().filter(|item| item.label == label);
        let item = matches.next().unwrap();
        assert_eq!(item.kind, kind, "{prefix}");
        assert_eq!(
            item.detail.as_deref().unwrap().split_whitespace().last(),
            Some(ty),
            "{prefix}"
        );
        assert!(matches.next().is_none(), "{prefix}");
    }
}

#[test]
fn resolve_completion_raw_qualified_segments_keep_the_resolved_alias_and_exclude_locals() {
    let text = "mod b { pub use crate::original as r#type; }
        pub fn original() {}
        fn f(typo: u8) { b::r#type(); }";
    let mut ask = session(text);
    for prefix in ["b::", "b::r", "b::r#", "b::r#ty", "b::r#type"] {
        let byte_offset = offset(text, prefix);
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let [item] = completion.items.as_slice() else {
            panic!("expected only the qualified function at {prefix}");
        };
        assert_eq!((item.label.as_str(), item.kind), ("r#type", 3), "{prefix}");
    }
}

#[test]
fn third_block_globs_offer_only_accessible_unambiguous_values_before_captures() {
    let text = "pub fn original() -> u16 { 1 }
        mod api {
            pub fn x() -> i32 { 2 }
            pub fn xray() {}
            pub fn xconflict() {}
            fn xprivate() {}
            pub type xtype = bool;
            pub use crate::original as xalias;
        }
        mod other {
            pub fn xconflict() -> bool { false }
            pub use crate::original as xalias;
        }
        fn f(x: u8) {
            let _glob = || { use crate::api::*; x() };
            let _sibling = || x;
            let _shadow = || { use crate::api::*; let x = true; x };
            let _first = || { use crate::original as x; use crate::api::*; x() };
            let _last = || { use crate::api::*; use crate::original as x; x() };
            let _nested = || { use crate::{api::*, other::*}; move || xray() };
        }";
    let mut ask = session(text);
    for (prefix, kind, ty) in [
        ("_sibling = || x", 6, "u8"),
        ("let x = true; x", 6, "bool"),
        (
            "_first = || { use crate::original as x; use crate::api::*; x",
            3,
            "u16",
        ),
        (
            "_last = || { use crate::api::*; use crate::original as x; x",
            3,
            "u16",
        ),
        ("_glob = || { use crate::api::*; x", 3, "i32"),
        ("move || x", 3, "i32"),
    ] {
        let byte_offset = offset(text, prefix);
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let mut matches = completion.items.iter().filter(|item| item.label == "x");
        let item = matches.next().unwrap();
        assert_eq!(item.kind, kind, "{prefix}");
        assert_eq!(
            item.detail.as_deref().unwrap().split_whitespace().last(),
            Some(ty),
            "{prefix}"
        );
        assert!(matches.next().is_none(), "{prefix}");
        if prefix == "move || x" {
            let labels = completion
                .items
                .iter()
                .map(|item| (item.label.as_str(), item.kind))
                .collect::<Vec<_>>();
            assert_eq!(labels, [("x", 3), ("xalias", 3), ("xray", 3)]);
        }
    }
}

#[test]
fn third_completion_prefers_local_tuple_and_unit_constructors_to_glob_functions() {
    let text = "mod api {
            pub fn Point() -> i32 { 1 }
            pub fn Marker() -> i32 { 2 }
            pub fn Record() -> i32 { 3 }
        }
        fn f() {
            use crate::api::*;
            struct Point(u8);
            struct Marker;
            struct Record { field: u8 }
            let _ = Point(1);
            let _ = Marker;
            let _ = Record();
        }";
    let mut ask = session(text);
    for (prefix, name) in [
        ("let _ = Point", "Point"),
        ("let _ = Marker", "Marker"),
        ("let _ = Record", "Record"),
    ] {
        let payload = ask(OverlayQuery::Completion {
            byte_offset: offset(text, prefix),
        })
        .unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let [item] = completion.items.as_slice() else {
            panic!("expected only {name}");
        };
        assert_eq!(item.label, name);
        let detail = item.detail.as_deref().unwrap();
        assert!(detail.contains(name), "{detail}");
        assert_eq!(item.kind == 3, name == "Record", "{detail}");
        assert_eq!(detail.contains("i32"), name == "Record", "{detail}");
    }
}

#[test]
fn third_completion_raw_constructor_shadows_glob_function_before_its_first_use() {
    let text = "mod api { pub fn r#type() -> i32 { 1 } pub fn r#typeof() {} }
        fn f() { use crate::api::*; struct r#type(u8); r#typeof(); }";
    let mut ask = session(text);
    for prefix in ["; r#ty", "struct r#type(u8); "] {
        let payload = ask(OverlayQuery::Completion {
            byte_offset: offset(text, prefix),
        })
        .unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let mut matches = completion
            .items
            .iter()
            .filter(|item| matches!(item.label.as_str(), "type" | "r#type"));
        let item = matches.next().unwrap();
        assert_eq!((item.label.as_str(), item.kind), ("r#type", 6), "{prefix}");
        let detail = item.detail.as_deref().unwrap();
        assert!(
            detail.contains("type") && !detail.contains("i32"),
            "{detail}"
        );
        assert!(matches.next().is_none(), "{prefix}");
        assert!(
            completion
                .items
                .iter()
                .any(|item| item.label == "r#typeof" && item.kind == 3)
        );
    }
}

#[test]
fn third_completion_macro_generated_block_item_masks_only_the_shadowed_glob() {
    let text = "macro_rules! make { () => { fn x() -> bool { true } } }
        mod api { pub fn x() -> i32 { 1 } pub fn xray() {} }
        fn f() { use crate::api::*; make!(); xray(); }
        fn g() { use crate::api::*; xray(); }";
    let mut ask = session(text);
    for (prefix, shadowed) in [("make!(); x", true), ("api::*; x", false)] {
        let payload = ask(OverlayQuery::Completion {
            byte_offset: offset(text, prefix),
        })
        .unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        assert!(
            completion
                .items
                .iter()
                .any(|item| item.label == "xray" && item.kind == 3)
        );
        let mut matches = completion.items.iter().filter(|item| item.label == "x");
        if let Some(item) = matches.next() {
            assert_eq!(item.kind, 3);
            let detail = item.detail.as_deref().unwrap();
            assert_eq!(
                detail.split_whitespace().last(),
                Some(if shadowed { "bool" } else { "i32" }),
                "{prefix}: {detail}"
            );
        } else {
            assert!(shadowed, "{prefix}");
        }
        assert!(matches.next().is_none(), "{prefix}");
    }
}

#[test]
fn third_completion_masks_ambiguous_glob_reexports_unless_explicitly_shadowed() {
    let text = "mod a { pub fn x() {} }
        mod b { pub fn x() {} }
        mod facade { pub use crate::a::*; pub use crate::b::*; }
        mod c { pub fn x() {} pub fn xray() {} }
        fn f() { use crate::{facade::*, c::*}; xray(); }
        fn g() { use crate::{facade::*, c::*}; use crate::c::x; xray(); }
        fn h() { use crate::{facade::*, c::*}; let x @ _ = true; xray(); }";
    let mut ask = session(text);
    for (prefix, expected) in [
        ("c::*}; x", None),
        ("use crate::c::x; x", Some(3)),
        ("let x @ _ = true; x", Some(6)),
    ] {
        let payload = ask(OverlayQuery::Completion {
            byte_offset: offset(text, prefix),
        })
        .unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        assert!(completion.items.iter().any(|item| item.label == "xray"));
        let mut matches = completion.items.iter().filter(|item| item.label == "x");
        assert_eq!(matches.next().map(|item| item.kind), expected, "{prefix}");
        assert!(matches.next().is_none(), "{prefix}");
    }
}

#[test]
fn third_completion_expanded_module_children_still_conflict_with_globs() {
    let text = "mod a { macro_rules! make { () => { pub fn x() -> bool { true } } } make!(); } mod b { pub fn x() -> i32 { 1 } pub fn xray() {} } fn f() { use crate::{a::*, b::*}; xray(); }";
    let payload = session(text)(OverlayQuery::Completion {
        byte_offset: offset(text, "b::*}; x"),
    })
    .unwrap();
    let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
    assert!(completion.items.iter().any(|item| item.label == "xray"));
    assert!(!completion.items.iter().any(|item| item.label == "x"));
}

#[test]
fn third_completion_block_foreign_items_mask_glob_values() {
    let text = "macro_rules! make { () => { unsafe extern \"C\" { fn x() -> bool; } } } mod api { pub fn x() -> i32 { 1 } pub fn xray() {} } fn f() { use crate::api::*; make!(); xray(); }";
    let payload = session(text)(OverlayQuery::Completion {
        byte_offset: offset(text, "make!(); x"),
    })
    .unwrap();
    let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
    assert!(completion.items.iter().any(|item| item.label == "xray"));
    assert!(!completion.items.iter().any(|item| {
        item.label == "x"
            && item
                .detail
                .as_deref()
                .is_some_and(|detail| detail.split_whitespace().last() == Some("i32"))
    }));
}

#[test]
fn third_completion_offers_glob_variant_constructors_before_their_first_use() {
    let text = "enum Choice { Xray, Xother }
        fn f() { use crate::Choice::*; let _ = Xray; }";
    let payload = session(text)(OverlayQuery::Completion {
        byte_offset: offset(text, "let _ = X"),
    })
    .unwrap();
    let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["Xother", "Xray"]);
}

#[test]
fn third_qualified_raw_completion_keeps_original_bytes_across_combining_marks() {
    let text = "mod b { pub use crate::original as café; }\r\n\
        pub fn original() -> u8 { 8 }\r\n\
        fn f(other: u8) { let _ = b::r#cafe\u{301}() + b::r#café() + other; }";
    let mut ask = session(text);
    for (prefix, spelling) in [
        ("b::r#café", "r#café"),
        ("b::r#cafe", "r#cafe\u{301}"),
        ("b::r#cafe\u{301}", "r#cafe\u{301}"),
    ] {
        let byte_offset = offset(text, prefix);
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let [item] = completion.items.as_slice() else {
            panic!("expected only the resolved reexport at {prefix}");
        };
        assert_eq!((item.label.as_str(), item.kind), (spelling, 3), "{prefix}");
    }
}

#[test]
fn boundary_closure_completion_follows_visible_bindings_only_until_an_item() {
    let text = "fn x() {}
        fn xray() {}
        fn f() {
            if let Some(x) = Some(1u8) {
                let _ = || x;
                let _nested = || move || x;
                let _param = |x: bool| x;
                let _shadow = |x: u16| move || x;
                fn inner() { let _ = || xray(); }
            } else { let _else = || x(); }
            match Some(1u32) {
                Some(x) if (|| x > 0)() => { let _arm = || x; }
                _ => { let _fallback = || x(); }
            }
        }";
    let mut ask = session(text);
    for (prefix, ty) in [
        ("let _ = || ", Some("u8")),
        ("_nested = || move || ", Some("u8")),
        ("_param = |x: bool| ", Some("bool")),
        ("_shadow = |x: u16| move || ", Some("u16")),
        ("fn inner() { let _ = || ", None),
        ("_else = || ", None),
        ("Some(x) if (|| ", Some("u32")),
        ("_arm = || ", Some("u32")),
        ("_fallback = || ", None),
    ] {
        let byte_offset = offset(text, prefix) + 1;
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let mut matches = completion.items.iter().filter(|item| item.label == "x");
        let item = matches.next().unwrap();
        if let Some(ty) = ty {
            assert_eq!(
                item.detail.as_deref().unwrap().split_whitespace().last(),
                Some(ty),
                "{prefix}"
            );
        } else {
            assert_eq!(item.kind, 3, "{prefix}");
        }
        assert!(matches.next().is_none(), "{prefix}");
    }
}

#[test]
fn contract_completion_tracks_conditional_bindings_from_guard_through_body_only() {
    let text = "pub fn f(x: i32) {
        if let Some(x) = Some(true) { let _plain: bool = x; }
        if let Some(x) = Some(0 < x) && x {
            let _: bool = x;
            let x = 1u16;
            let _: u16 = x;
        } else { let _: i32 = x; }
        while let Some(x) = Some(1u8) { let _: u8 = x; break; }
        match Some(1u64) {
            Some(x) if x > 0 => { let _: u64 = x; }
            _ => { let _fallback: i32 = x; }
        }
        let _after: i32 = x;
    }";
    let mut ask = session(text);
    for (prefix, ty) in [
        ("_plain: bool = ", "bool"),
        ("Some(0 < ", "i32"),
        ("&& ", "bool"),
        ("_: bool = ", "bool"),
        ("_: u16 = ", "u16"),
        ("else { let _: i32 = ", "i32"),
        ("_: u8 = ", "u8"),
        ("Some(x) if ", "u64"),
        ("_: u64 = ", "u64"),
        ("_fallback: i32 = ", "i32"),
        ("_after: i32 = ", "i32"),
    ] {
        let byte_offset = offset(text, prefix) + 1;
        let payload = ask(OverlayQuery::Completion { byte_offset }).unwrap();
        let completion = CompletionPayload::from_payload_bytes(&payload).unwrap();
        let mut matches = completion.items.iter().filter(|item| item.label == "x");
        let detail = matches
            .next()
            .and_then(|item| item.detail.as_deref())
            .unwrap();
        assert_eq!(
            detail.split_whitespace().last(),
            Some(ty),
            "{prefix}: {detail}"
        );
        assert!(matches.next().is_none(), "{prefix}");
    }
}
