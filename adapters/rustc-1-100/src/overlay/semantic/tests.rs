use crabinary::adapter::{
    AdapterResponse, CompletionPayload, HoverPayload, InspectOverlayRequest, LocationsPayload,
    OverlayQuery, RenamePayload, SEMANTIC_TOKEN_TYPES, SemanticTokensPayload, SnapshotHash,
};
use crabinary::error::CrabinaryError;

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
