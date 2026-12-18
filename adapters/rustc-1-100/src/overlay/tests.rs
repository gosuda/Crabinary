use crabinary::adapter::{
    CompletionPayload, DocumentSymbolsPayload, FoldingRangesPayload, HoverPayload,
    InlayHintsPayload, LocationsPayload, RenamePayload, SelectionRangesPayload, SemanticTokenSpan,
    SemanticTokensPayload, SignatureHelpPayload, U32SliceView, WorkspaceSymbolsPayload,
};

use super::*;
use crate::tests::{TEST_COMPILER_LOCK, TempTestDir, empty_str_list, saved_disk, str_list_view};

fn inspect_req<'a>(
    id: u64,
    doc_gen: u64,
    ws_str: &'a str,
    text: &'a str,
    trusted: bool,
    args: crabinary::wire::StrListView<'a>,
    query: OverlayQuery<'a>,
) -> InspectOverlayRequest<'a> {
    InspectOverlayRequest {
        request_id: id,
        session_id: 9,
        document_generation: doc_gen,
        base: saved_disk(10),
        overlay_hash: SnapshotHash::hash_bytes(text.as_bytes()),
        workspace_root: ws_str,
        document_path: "src/lib.rs",
        document_version: i32::try_from(doc_gen).unwrap(),
        document_text: text,
        trusted,
        rustc_args: args,
        query,
    }
}

fn query_payload(
    state: &mut OverlaySessionState,
    req: &InspectOverlayRequest<'_>,
) -> (bool, Vec<u8>) {
    let AdapterResponse::OverlayResult {
        complete, payload, ..
    } = state.inspect_overlay(req).unwrap()
    else {
        panic!("expected OverlayResult");
    };
    (complete, payload)
}

#[test]
fn syntax_worker_handles_symbols_folds_selections_and_incomplete_recovery() {
    let mut state = OverlaySessionState::default();
    let src = "mod inner {\n    pub struct Pair { pub a: u32 }\n    pub fn sum(x: u32, y: u32) -> u32 {\n        x + y\n    }\n}\n";
    let args = empty_str_list();
    let (complete, sym_bytes) = query_payload(
        &mut state,
        &inspect_req(1, 1, "", src, true, args, OverlayQuery::DocumentSymbols),
    );
    assert!(complete);
    let syms = DocumentSymbolsPayload::from_payload_bytes(&sym_bytes).unwrap();
    assert!(
        syms.0
            .iter()
            .any(|s| s.name == "inner" && s.child_count >= 2)
    );
    assert!(syms.0.iter().any(|s| s.name == "sum"));

    let (_, fold_bytes) = query_payload(
        &mut state,
        &inspect_req(2, 1, "", src, true, args, OverlayQuery::FoldingRanges),
    );
    assert_ne!(
        FoldingRangesPayload::from_payload_bytes(&fold_bytes)
            .unwrap()
            .0
            .len(),
        0
    );

    let sel_off = [u32::try_from(src.find("x + y").unwrap()).unwrap()];
    let (_, sel_bytes) = query_payload(
        &mut state,
        &inspect_req(
            3,
            1,
            "",
            src,
            true,
            args,
            OverlayQuery::SelectionRanges {
                byte_offsets: U32SliceView::from_slice(&sel_off),
            },
        ),
    );
    assert_ne!(
        SelectionRangesPayload::from_payload_bytes(&sel_bytes)
            .unwrap()
            .0
            .len(),
        0
    );

    let AdapterResponse::OverlayResult {
        complete: err_complete,
        diagnostics,
        ..
    } = state
        .inspect_overlay(&inspect_req(
            4,
            2,
            "",
            "pub fn broken( {\n",
            true,
            args,
            OverlayQuery::SyntaxDiagnostics,
        ))
        .unwrap()
    else {
        panic!("expected OverlayResult");
    };
    assert!(!err_complete);
    assert_ne!(diagnostics.len(), 0);
}

fn setup_semantic_fixture(tmp: &TempTestDir) -> (OverlaySessionState, String, String, u32, u32) {
    let ws = tmp.path();
    tmp.write(
        "src/lib.rs",
        "mod helper;\npub fn caller() -> u32 {\n    let val = helper::compute(2, 3);\n    val\n}\n",
    );
    tmp.write(
        "src/helper.rs",
        "pub fn compute(a: u32, b: u32) -> u32 {\n    a + b\n}\n",
    );
    let mut state = OverlaySessionState::default();
    let helper_unsaved =
        "pub fn compute(a: u32, b: u32) -> u32 {\n    a * b\n}\npub fn added_live() -> u32 { 9 }\n";
    let _ = state
        .sync_overlay(
            9,
            (1, 1),
            SnapshotHash::hash_bytes(helper_unsaved.as_bytes()),
            &ws.join("src/helper.rs").display().to_string(),
            helper_unsaved,
        )
        .unwrap();
    let lib_unsaved = "mod helper;\npub fn caller() -> u32 {\n    let res = helper::added_live() + helper::compute(2, 3);\n    res\n}\n".to_owned();
    let call_off = u32::try_from(lib_unsaved.find("compute(2, 3)").unwrap()).unwrap();
    let arg_off = u32::try_from(lib_unsaved.find("3)").unwrap()).unwrap();
    (
        state,
        ws.display().to_string(),
        lib_unsaved,
        call_off,
        arg_off,
    )
}

#[test]
fn semantic_worker_navigation_and_completion_queries_work_across_overlays() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-nav");
    let (mut state, ws_str, lib_unsaved, call_off, _) = setup_semantic_fixture(&tmp);
    let mut args_buf = Vec::new();
    let args = str_list_view(&["--edition=2024", "--crate-type=lib"], &mut args_buf);
    let mut ask = |id: u64, query: OverlayQuery<'_>| {
        query_payload(
            &mut state,
            &inspect_req(id, 2, &ws_str, &lib_unsaved, true, args, query),
        )
    };

    let (complete, hover_b) = ask(
        1,
        OverlayQuery::Hover {
            byte_offset: call_off,
        },
    );
    assert!(complete);
    assert!(
        HoverPayload::from_payload_bytes(&hover_b)
            .unwrap()
            .contents
            .is_some()
    );

    let (_, def_b) = ask(
        2,
        OverlayQuery::Definition {
            byte_offset: call_off,
        },
    );
    assert_ne!(
        LocationsPayload::from_payload_bytes(&def_b)
            .unwrap()
            .0
            .len(),
        0
    );

    let (_, ref_b) = ask(
        3,
        OverlayQuery::References {
            byte_offset: call_off,
        },
    );
    assert_ne!(
        LocationsPayload::from_payload_bytes(&ref_b)
            .unwrap()
            .0
            .len(),
        0
    );

    let (_, comp_b) = ask(
        4,
        OverlayQuery::Completion {
            byte_offset: call_off,
        },
    );
    assert_ne!(
        CompletionPayload::from_payload_bytes(&comp_b)
            .unwrap()
            .items
            .len(),
        0
    );

    let (_, rename_b) = ask(
        5,
        OverlayQuery::Rename {
            byte_offset: call_off,
            new_name: "calc",
        },
    );
    assert_ne!(
        RenamePayload::from_payload_bytes(&rename_b)
            .unwrap()
            .edits
            .len(),
        0
    );
}

#[test]
fn semantic_worker_symbols_signature_tokens_and_inlay_hints_work_across_overlays() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-sym");
    let (mut state, ws_str, lib_unsaved, _, arg_off) = setup_semantic_fixture(&tmp);
    let mut args_buf = Vec::new();
    let args = str_list_view(&["--edition=2024", "--crate-type=lib"], &mut args_buf);

    let (_, sym_b) = query_payload(
        &mut state,
        &inspect_req(
            6,
            2,
            &ws_str,
            &lib_unsaved,
            true,
            args,
            OverlayQuery::WorkspaceSymbols { query: "added" },
        ),
    );
    assert!(
        WorkspaceSymbolsPayload::from_payload_bytes(&sym_b)
            .unwrap()
            .0
            .iter()
            .any(|s| s.name == "added_live")
    );

    let (_, sig_b) = query_payload(
        &mut state,
        &inspect_req(
            7,
            2,
            &ws_str,
            &lib_unsaved,
            true,
            args,
            OverlayQuery::SignatureHelp {
                byte_offset: arg_off,
            },
        ),
    );
    assert_ne!(
        SignatureHelpPayload::from_payload_bytes(&sig_b)
            .unwrap()
            .signatures
            .len(),
        0
    );

    let (_, tok_b) = query_payload(
        &mut state,
        &inspect_req(
            8,
            2,
            &ws_str,
            &lib_unsaved,
            true,
            args,
            OverlayQuery::SemanticTokens,
        ),
    );
    assert_ne!(
        SemanticTokensPayload::from_payload_bytes(&tok_b)
            .unwrap()
            .0
            .len(),
        0
    );

    let (_, hint_b) = query_payload(
        &mut state,
        &inspect_req(
            9,
            2,
            &ws_str,
            &lib_unsaved,
            true,
            args,
            OverlayQuery::InlayHints,
        ),
    );
    assert_ne!(
        InlayHintsPayload::from_payload_bytes(&hint_b)
            .unwrap()
            .0
            .len(),
        0
    );
}

#[test]
fn resolved_tokens_distinguish_a_function_from_its_shadowing_local_across_edits() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-resolved-tokens");
    let initial = "fn café() {}\npub fn démo() { let café = café(); café }\n";
    let revised = "fn café() {}\npub fn démo() { café(); let café = café; café() }\n";
    tmp.write("src/lib.rs", initial);
    let ws = tmp.path().display().to_string();
    let mut state = OverlaySessionState::default();
    let mut args_buf = Vec::new();
    let args = str_list_view(&["--edition=2024", "--crate-type=lib"], &mut args_buf);
    let mut check = |version: u8, text: &str, expected: &[SemanticTokenSpan]| {
        let req = InspectOverlayRequest {
            document_version: version.into(),
            ..inspect_req(
                version.into(),
                1,
                &ws,
                text,
                true,
                args,
                OverlayQuery::SemanticTokens,
            )
        };
        let (complete, payload) = query_payload(&mut state, &req);
        assert!(complete, "version {version}");
        let tokens = SemanticTokensPayload::from_payload_bytes(&payload).unwrap();
        assert_eq!(tokens.0.as_slice(), expected, "version {version}");
    };
    let token = |byte_start, token_type| SemanticTokenSpan {
        byte_start,
        byte_len: 5,
        token_type,
        token_modifiers: 0,
    };
    check(1, initial, &[token(35, 11), token(43, 7), token(52, 11)]);
    check(
        2,
        revised,
        &[token(31, 7), token(44, 11), token(52, 7), token(59, 11)],
    );
}

#[test]
fn semantic_worker_close_overlay_and_untrusted_macros_mark_incomplete() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-untrusted");
    let ws = tmp.path();
    tmp.write(
        "src/lib.rs",
        "mod helper;\npub fn caller() -> u32 { helper::added_live() }\n",
    );
    tmp.write("src/helper.rs", "pub fn existing() -> u32 { 1 }\n");

    let mut state = OverlaySessionState::default();
    let mut args_buf = Vec::new();
    let args = str_list_view(&["--edition=2024", "--crate-type=lib"], &mut args_buf);
    let ws_str = ws.display().to_string();

    let (untrusted_ok, _) = query_payload(
        &mut state,
        &inspect_req(
            1,
            1,
            &ws_str,
            "macro_rules! m { () => { 1 } }\npub fn k() -> u32 { m!() }\n",
            false,
            args,
            OverlayQuery::SemanticDiagnostics,
        ),
    );
    assert!(!untrusted_ok);

    let helper_unsaved = "pub fn added_live() -> u32 { 9 }\n";
    let lib_unsaved = "mod helper;\npub fn caller() -> u32 { helper::added_live() }\n";
    let helper_path = ws.join("src/helper.rs").display().to_string();
    let _ = state
        .sync_overlay(
            9,
            (2, 2),
            SnapshotHash::hash_bytes(helper_unsaved.as_bytes()),
            &helper_path,
            helper_unsaved,
        )
        .unwrap();
    let (before_close, _) = query_payload(
        &mut state,
        &inspect_req(
            2,
            2,
            &ws_str,
            lib_unsaved,
            true,
            args,
            OverlayQuery::SemanticDiagnostics,
        ),
    );
    assert!(before_close);

    let _ = state.close_overlay(9, &helper_path).unwrap();
    let (after_close, _) = query_payload(
        &mut state,
        &inspect_req(
            3,
            3,
            &ws_str,
            lib_unsaved,
            true,
            args,
            OverlayQuery::SemanticDiagnostics,
        ),
    );
    assert!(!after_close);
}
