use crabinary_engine::adapter::{
    AdapterDiagnostic, CompletionPayload, DocumentSymbolsPayload, FoldingRangesPayload,
    HoverPayload, InlayHintsPayload, LocationsPayload, RenamePayload, SelectionRangesPayload,
    SemanticTokenSpan, SemanticTokensPayload, SignatureHelpPayload, U32SliceView,
    WorkspaceSymbolsPayload,
};

use super::*;
use crate::tests::{TEST_COMPILER_LOCK, TempTestDir, empty_str_list, saved_disk, str_list_view};

fn inspect_req<'a>(
    id: u64,
    doc_gen: u64,
    ws_str: &'a str,
    text: &'a str,
    trusted: bool,
    args: crabinary_engine::wire::StrListView<'a>,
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
fn syntax_stops_after_128_delimiters_without_counting_literals() -> Result<(), CrabinaryError> {
    let mut state = OverlaySessionState::default();
    for (generation, depth) in [(1, 128), (2, 129)] {
        let source = format!(
            "fn sample() {} let _ = \"{{{{\"; /* (( */ {}",
            "{".repeat(depth),
            "}".repeat(depth)
        );
        let request = inspect_req(
            generation,
            generation,
            "",
            &source,
            false,
            empty_str_list(),
            OverlayQuery::DocumentSymbols,
        );
        let AdapterResponse::OverlayResult {
            complete,
            diagnostics,
            payload,
            ..
        } = state.inspect_overlay(&request)?
        else {
            panic!("expected document symbols");
        };
        assert_eq!(diagnostics, Vec::<AdapterDiagnostic>::new());
        assert_eq!(complete, depth == 128);
        if complete {
            let symbols = DocumentSymbolsPayload::from_payload_bytes(&payload)?;
            assert!(symbols.0.iter().any(|symbol| symbol.name == "sample"));
        } else {
            assert_eq!(payload, Vec::<u8>::new());
        }
    }
    Ok(())
}

#[test]
fn overlay_rejects_unsafe_diagnostic_and_private_options() {
    for (trusted, options) in [
        (true, &["--warn=help"][..]),
        (true, &["--allow=--emit=link"][..]),
        (true, &["--cap-lints=anything"][..]),
        (true, &["--force-warn=@flags"][..]),
        (true, &["--crabinary-actions"][..]),
        (false, &["--crabinary-inputs", "--crabinary-actions"][..]),
        (true, &["--crabinary-env=NAME=not-a-digest"][..]),
    ] {
        let mut buf = Vec::new();
        let request = inspect_req(
            1,
            1,
            "",
            "",
            trusted,
            str_list_view(options, &mut buf),
            OverlayQuery::SemanticDiagnostics,
        );
        assert!(matches!(
            validate_query(&request),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }
}

#[test]
fn overlay_accepts_only_inline_semantic_codegen_options() -> Result<(), CrabinaryError> {
    let mut buf = Vec::new();
    let mut validate = |args: &[&str], trusted| {
        let req = inspect_req(
            1,
            1,
            "",
            "",
            trusted,
            str_list_view(args, &mut buf),
            OverlayQuery::SemanticDiagnostics,
        );
        validate_query(&req).map(|options| options.edition)
    };
    for trusted in [false, true] {
        for option in [
            "-Cdebug-assertions=true",
            "-Coverflow-checks=no",
            "-Copt-level=0",
            "-Copt_level=3",
            "-Copt-level=s",
            "-Copt-level=z",
            "-Cpanic=abort",
            "-Cpanic=unwind",
            "-Ctarget-cpu=x86-64-v3",
            "-Ctarget-feature=+sse4.1,-avx2",
            "-Crelocation-model=pic",
            "-Ccode-model=small",
        ] {
            assert_eq!(
                validate(&[option, "--edition=2021"], trusted)?,
                Edition::Edition2021
            );
        }
        for option in [
            "-Cdebug-assertions=maybe",
            "-Coverflow-checks=",
            "-Copt-level=4",
            "-Copt-level=2=3",
            "-Cpanic=unwind -Clinker=tool",
            "-Ctarget-cpu=../../tool",
            "-Ctarget-cpu=help",
            "-Ctarget-feature=avx2",
            "-Ctarget-feature=+avx2,",
            "-Ctarget-feature=+avx2,-@flags",
            "-Crelocation-model=other",
            "-Ccode-model=other",
            "-Cincremental=/tmp/cache",
            "-Clinker=/tmp/tool",
            "-Cprofile-use=/tmp/profile",
            "-Cllvm-args=--help",
            "--codegen=opt-level=2",
            "--emit=metadata",
            "@flags",
        ] {
            assert!(
                matches!(
                    validate(&[option], trusted),
                    Err(CrabinaryError::InvalidInput { .. })
                ),
                "{option}"
            );
        }
        for args in [["-C", "opt-level=2"], ["-Copt-level", "2"]] {
            assert!(matches!(
                validate(&args, trusted),
                Err(CrabinaryError::InvalidInput { .. })
            ));
        }
    }
    for option in ["--extern=foo=/tmp/libfoo.rmeta", "-Ldependency=/tmp/deps"] {
        assert_eq!(validate(&[option], true)?, Edition::Edition2024);
        assert!(matches!(
            validate(&[option], false),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }
    Ok(())
}

#[test]
fn references_follow_test_cfg_and_the_last_debug_assertion_setting() -> Result<(), CrabinaryError> {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-test-profile");
    let source = "pub fn target() {}\n#[cfg(all(test, not(debug_assertions)))] mod child;\n";
    tmp.write("src/lib.rs", source);
    tmp.write("src/child.rs", "pub fn caller() { super::target(); }\n");
    let workspace = tmp.path().display().to_string();
    let child = tmp.path().join("src/child.rs");
    let mut state = OverlaySessionState::default();
    for (id, setting, included) in [(1, "no", true), (2, "yes", false)] {
        let mut buf = Vec::new();
        let args = str_list_view(
            &[
                "--test",
                "--edition=2021",
                "-Cdebug-assertions=true",
                "-Coverflow-checks=false",
                "-Copt-level=1",
                &format!("-Cdebug-assertions={setting}"),
            ],
            &mut buf,
        );
        let req = inspect_req(
            id,
            1,
            &workspace,
            source,
            false,
            args,
            OverlayQuery::References { byte_offset: 7 },
        );
        let (complete, payload) = query_payload(&mut state, &req);
        assert!(complete);
        let spans = LocationsPayload::from_payload_bytes(&payload)?.0;
        assert!(spans.iter().any(|span| span.byte_start == 7));
        assert_eq!(
            spans
                .iter()
                .any(|span| Path::new(&span.file) == child && span.byte_start == 25),
            included
        );
    }
    Ok(())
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

fn sync_revision(
    state: &mut OverlaySessionState,
    req: &InspectOverlayRequest<'_>,
) -> Result<AdapterResponse, CrabinaryError> {
    state.sync_overlay(
        req.session_id,
        (req.document_generation, req.document_version),
        req.overlay_hash,
        req.document_path,
        req.document_text,
    )
}

fn assert_dependency_diagnostics(
    state: &mut OverlaySessionState,
    workspace: &Path,
    source: &str,
    expected: Option<&str>,
) {
    let request = inspect_req(
        1,
        1,
        workspace.to_str().unwrap(),
        source,
        true,
        empty_str_list(),
        OverlayQuery::SemanticDiagnostics,
    );
    let AdapterResponse::OverlayResult {
        complete,
        diagnostics,
        ..
    } = state.inspect_overlay(&request).unwrap()
    else {
        panic!("expected semantic diagnostics");
    };
    assert_eq!(complete, expected.is_none(), "{diagnostics:?}");
    if let Some(code) = expected {
        assert!(
            diagnostics
                .iter()
                .any(|d| d.severity == 1 && d.code.as_deref() == Some(code)),
            "expected {code}: {diagnostics:?}"
        );
    } else {
        assert_eq!(diagnostics, []);
    }
}

#[test]
fn third_warm_include_bytes_follows_changes_and_restoration_beyond_link_parent() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("include-link-parent");
    let source = r#"pub const DATA: &[u8; 3] = include_bytes!("link/../data");"#;
    tmp.write("src/data", "abc");
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("src/link")).unwrap();
    let mut state = OverlaySessionState::default();
    for (contents, expected) in [("abc", None), ("abcd", Some("E0308")), ("abc", None)] {
        tmp.write("src/other/data", contents);
        assert_dependency_diagnostics(&mut state, tmp.path(), source, expected);
    }
}

#[test]
fn third_warm_include_bytes_rechecks_link_target_despite_unrelated_overlay() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("include-link-overlay");
    let source = r#"pub const DATA: &[u8; 3] = include_bytes!("link/../data");"#;
    tmp.write("src/data", "disk");
    tmp.write("src/other/data", "longer");
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::fs::create_dir(tmp.path().join("src/sub")).unwrap();
    let link = tmp.path().join("src/link");
    let mut state = OverlaySessionState::default();
    let overlay = InspectOverlayRequest {
        document_path: "src/data",
        ..inspect_req(
            2,
            1,
            tmp.path().to_str().unwrap(),
            "abc",
            true,
            empty_str_list(),
            OverlayQuery::SyntaxDiagnostics,
        )
    };
    sync_revision(&mut state, &overlay).unwrap();
    for (target, expected) in [("sub", None), ("other/sub", Some("E0308")), ("sub", None)] {
        std::os::unix::fs::symlink(target, &link).unwrap();
        assert_dependency_diagnostics(&mut state, tmp.path(), source, expected);
        std::fs::remove_file(&link).unwrap();
    }
}

#[test]
fn third_warm_include_bytes_uses_the_exact_open_spelling_beyond_link_parent() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("include-open-link-parent");
    let source = r#"pub const DATA: &[u8; 3] = include_bytes!("link/../data");"#;
    tmp.write("src/data", "disk");
    tmp.write("src/other/data", "abc");
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("src/link")).unwrap();
    let mut state = OverlaySessionState::default();
    let path = "src/link/../data";
    state
        .sync_overlay(9, (1, 1), SnapshotHash::hash_bytes(b"abcd"), path, "abcd")
        .unwrap();
    for _ in 0..2 {
        assert_dependency_diagnostics(&mut state, tmp.path(), source, Some("E0308"));
    }
    state.close_overlay(9, path).unwrap();
    assert_dependency_diagnostics(&mut state, tmp.path(), source, None);
}

#[test]
fn third_warm_include_bytes_keeps_the_open_entry_when_its_leaf_link_dangles() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("include-dangling-leaf");
    let source = r#"pub const DATA: &[u8; 3] = include_bytes!("sub/../data");"#;
    tmp.write("src/payload", "disk");
    std::fs::create_dir(tmp.path().join("src/sub")).unwrap();
    std::os::unix::fs::symlink("payload", tmp.path().join("src/data")).unwrap();
    let mut state = OverlaySessionState::default();
    state
        .sync_overlay(
            9,
            (1, 1),
            SnapshotHash::hash_bytes(b"abc"),
            "src/data",
            "abc",
        )
        .unwrap();
    assert_dependency_diagnostics(&mut state, tmp.path(), source, None);
    std::fs::remove_file(tmp.path().join("src/payload")).unwrap();
    assert_dependency_diagnostics(&mut state, tmp.path(), source, None);
    state.close_overlay(9, "src/data").unwrap();
    let request = inspect_req(
        1,
        1,
        tmp.path().to_str().unwrap(),
        source,
        true,
        empty_str_list(),
        OverlayQuery::SemanticDiagnostics,
    );
    let AdapterResponse::OverlayResult {
        complete,
        diagnostics,
        ..
    } = state.inspect_overlay(&request).unwrap()
    else {
        panic!("expected semantic diagnostics");
    };
    assert!(
        !complete
            && diagnostics.iter().any(|diagnostic| diagnostic.severity == 1
                && diagnostic.message.contains("couldn't read")
                && diagnostic.message.contains("data")),
        "{diagnostics:?}"
    );
}

#[test]
fn third_warm_include_bytes_reports_incomplete_when_open_spellings_diverge() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("include-divergent-spellings");
    tmp.write("src/data", "disk");
    tmp.write("src/other/data", "abc");
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("src/link")).unwrap();
    let request = inspect_req(
        1,
        1,
        tmp.path().to_str().unwrap(),
        r#"pub const DATA: &[u8; 3] = include_bytes!("link/../data");"#,
        true,
        empty_str_list(),
        OverlayQuery::SemanticDiagnostics,
    );
    for paths in [
        ["src/data", "src/link/../data"],
        ["src/link/../data", "src/data"],
    ] {
        let mut state = OverlaySessionState::default();
        for path in paths {
            state
                .sync_overlay(
                    request.session_id,
                    (1, 1),
                    SnapshotHash::hash_bytes(b"abcd"),
                    path,
                    "abcd",
                )
                .unwrap();
        }
        assert!(
            matches!(state.inspect_overlay(&request).unwrap(), AdapterResponse::OverlayResult { complete: false, diagnostics, .. } if diagnostics.is_empty())
        );
    }
}

#[test]
fn third_diagnostics_read_the_open_spelling_of_explicit_and_inferred_crate_roots() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("routed-crate-root");
    tmp.write("src/lib.rs", "pub const N: u8 = 1;");
    tmp.write("src/other/lib.rs", "pub const N: u8 = 2;");
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("src/link")).unwrap();
    let path = "src/link/../lib.rs";
    for args in [&["--crate-type=lib", path][..], &["--crate-type=lib"][..]] {
        let mut buf = Vec::new();
        let request = InspectOverlayRequest {
            document_path: path,
            ..inspect_req(
                1,
                1,
                tmp.path().to_str().unwrap(),
                "pub const N: u8 = false;",
                true,
                str_list_view(args, &mut buf),
                OverlayQuery::SemanticDiagnostics,
            )
        };
        let AdapterResponse::OverlayResult {
            complete,
            diagnostics,
            ..
        } = OverlaySessionState::default()
            .inspect_overlay(&request)
            .unwrap()
        else {
            panic!("expected semantic diagnostics");
        };
        assert!(
            !complete
                && diagnostics.iter().any(|d| d.severity == 1
                    && d.code.as_deref() == Some("E0308")
                    && d.file.ends_with("lib.rs")),
            "{args:?}: {diagnostics:?}"
        );
    }
}

#[test]
fn third_same_revision_inspect_refuses_divergent_include_bytes_spellings() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("include-divergent-inspect");
    tmp.write(
        "src/lib.rs",
        r#"pub const DATA: &[u8; 3] = include_bytes!("link/../data");"#,
    );
    tmp.write("src/data", "disk");
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("src/link")).unwrap();
    let mut buf = Vec::new();
    let request = InspectOverlayRequest {
        document_path: "src/link/../data",
        ..inspect_req(
            1,
            1,
            tmp.path().to_str().unwrap(),
            "abcd",
            true,
            str_list_view(&["--crate-type=lib", "src/lib.rs"], &mut buf),
            OverlayQuery::SemanticDiagnostics,
        )
    };
    let mut state = OverlaySessionState::default();
    sync_revision(
        &mut state,
        &InspectOverlayRequest {
            document_path: "src/data",
            ..request
        },
    )
    .unwrap();
    for contents in ["abc", "ab"] {
        tmp.write("src/other/data", contents);
        let AdapterResponse::OverlayResult {
            complete,
            diagnostics,
            ..
        } = state.inspect_overlay(&request).unwrap()
        else {
            panic!("expected semantic diagnostics");
        };
        assert!(
            !complete && diagnostics.is_empty(),
            "{contents}: {diagnostics:?}"
        );
    }
}

#[test]
fn third_warm_module_lookup_observes_second_candidate_beyond_link_parent() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("module-link-parent");
    let source = r#"#[path = "link/.."] pub mod group { pub mod choice; }"#;
    std::fs::create_dir_all(tmp.path().join("src/other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("src/link")).unwrap();
    tmp.write("src/other/choice.rs", "pub const VALUE: u8 = 1;");
    std::os::unix::fs::symlink("other/choice.rs", tmp.path().join("src/choice.rs")).unwrap();
    let mut state = OverlaySessionState::default();
    assert_dependency_diagnostics(&mut state, tmp.path(), source, None);
    let second = tmp.write("src/other/choice/mod.rs", "pub const VALUE: u8 = 2;");
    assert_dependency_diagnostics(&mut state, tmp.path(), source, Some("E0761"));
    std::fs::remove_file(second).unwrap();
    assert_dependency_diagnostics(&mut state, tmp.path(), source, None);
}

#[test]
fn third_warm_external_include_rechecks_text_beyond_link_parent() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("external-include-link-parent");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let source = r#"pub const VALUE: u8 = include!("../../link/../value.rs");"#;
    tmp.write("value.rs", "42");
    std::fs::create_dir_all(tmp.path().join("other/sub")).unwrap();
    std::os::unix::fs::symlink("other/sub", tmp.path().join("link")).unwrap();
    let mut state = OverlaySessionState::default();
    for (contents, expected) in [("42", None), ("false", Some("E0308")), ("42", None)] {
        tmp.write("other/value.rs", contents);
        assert_dependency_diagnostics(&mut state, &workspace, source, expected);
    }
}

fn alias_fixture(tmp: &TempTestDir) -> (InspectOverlayRequest<'_>, InspectOverlayRequest<'_>) {
    let ws = tmp.path().to_str().unwrap();
    let lib = "mod helper;\npub fn caller() -> i32 { helper::value() }\n";
    tmp.write("src/lib.rs", lib);
    tmp.write("src/helper.rs", "pub fn value() -> i32 { 42 }\n");
    let caller = inspect_req(
        1,
        1,
        ws,
        lib,
        true,
        empty_str_list(),
        OverlayQuery::SemanticDiagnostics,
    );
    let helper = InspectOverlayRequest {
        document_path: "src/./helper.rs",
        ..inspect_req(
            2,
            4,
            ws,
            "pub fn value() -> bool { true }\n",
            true,
            empty_str_list(),
            OverlayQuery::SyntaxDiagnostics,
        )
    };
    (caller, helper)
}

fn assert_caller_type(
    state: &mut OverlaySessionState,
    caller: &InspectOverlayRequest<'_>,
    expects_i32: bool,
) {
    let AdapterResponse::OverlayResult {
        complete,
        diagnostics,
        ..
    } = state.inspect_overlay(caller).unwrap()
    else {
        panic!("expected caller diagnostics");
    };
    assert_eq!(complete, expects_i32, "{diagnostics:?}");
    if expects_i32 {
        assert_eq!(diagnostics, []);
    } else {
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0308")
                    && d.severity == 1
                    && Path::new(&d.file).ends_with("src/lib.rs")),
            "the unsaved bool must conflict with the caller's i32: {diagnostics:?}"
        );
    }
}

#[test]
fn pinned_unbound_close_rejects_both_alias_directions_without_losing_text() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("unbound-alias");
    let (caller, helper) = alias_fixture(&tmp);
    let absolute = tmp.path().join("src/helper.rs");
    let absolute = absolute.to_str().unwrap();
    for (opened, other) in [
        (absolute, helper.document_path),
        (helper.document_path, absolute),
    ] {
        let mut state = OverlaySessionState::default();
        sync_revision(
            &mut state,
            &InspectOverlayRequest {
                document_path: opened,
                ..helper
            },
        )
        .unwrap();
        assert!(matches!(
            state.close_overlay(9, other),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        assert_caller_type(&mut state, &caller, false);
        state.close_overlay(9, other).unwrap();
        state.close_overlay(9, opened).unwrap();
        assert_caller_type(&mut state, &caller, true);
    }
}

#[test]
fn resolve_relative_alias_close_requires_binding_in_both_directions() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("relative-alias");
    let (caller, helper) = alias_fixture(&tmp);
    let name = tmp.path().file_name().unwrap().to_str().unwrap();
    let via_parent = format!("../{name}/src/helper.rs");
    for (opened, closing) in [
        (via_parent.as_str(), "src/helper.rs"),
        ("src/helper.rs", via_parent.as_str()),
    ] {
        let mut state = OverlaySessionState::default();
        let revision = InspectOverlayRequest {
            document_path: opened,
            ..helper
        };
        sync_revision(&mut state, &revision).unwrap();
        assert!(matches!(
            state.close_overlay(9, closing),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        assert_caller_type(&mut state, &caller, false);
        state.close_overlay(9, closing).unwrap();
        assert_caller_type(&mut state, &caller, true);
        assert!(matches!(
            sync_revision(&mut state, &revision),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }
}

#[test]
fn resolve_unbound_close_keeps_distinct_parent_keys() -> Result<(), CrabinaryError> {
    let mut state = OverlaySessionState::default();
    let text = "struct Live;";
    let digest = SnapshotHash::hash_bytes(text.as_bytes());
    state.sync_overlay(9, (1, 1), digest, "../../lib.rs", text)?;
    state.close_overlay(9, "../nested/lib.rs")?;
    state.close_overlay(9, "../../../a/b/lib.rs")?;
    assert!(matches!(
        state.close_overlay(9, "../../../project/lib.rs"),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    state.sync_overlay(9, (2, 1), digest, "lib.rs", text)?;
    state.close_overlay(9, "lib.rs")?;
    state.close_overlay(9, "./lib.rs")?;
    state.sync_overlay(9, (1, 2), digest, "../../lib.rs", text)?;
    assert!(matches!(
        state.sync_overlay(9, (2, 2), digest, "lib.rs", text),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    Ok(())
}

#[test]
fn pinned_closed_generation_cannot_reenter_through_sync_or_inspect_alias() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("closed-alias");
    let (caller, helper) = alias_fixture(&tmp);
    let absolute = tmp.path().join("src/nested/../helper.rs");
    let alias = InspectOverlayRequest {
        document_path: absolute.to_str().unwrap(),
        document_version: 8,
        ..helper
    };
    let mut state = OverlaySessionState::default();
    sync_revision(&mut state, &helper).unwrap();
    state.close_overlay(9, helper.document_path).unwrap();
    assert!(sync_revision(&mut state, &alias).is_err());
    assert!(state.inspect_overlay(&alias).is_err());
    assert_caller_type(&mut state, &caller, true);
    assert!(sync_revision(&mut state, &alias).is_err());
    assert!(state.inspect_overlay(&alias).is_err());
    let reopened = InspectOverlayRequest {
        document_generation: 5,
        document_version: 1,
        ..alias
    };
    assert!(query_payload(&mut state, &reopened).0);
    assert_caller_type(&mut state, &caller, false);
    state.close_overlay(9, helper.document_path).unwrap();
    assert_caller_type(&mut state, &caller, true);
}

#[test]
fn pinned_bound_alias_close_restores_disk_without_closing_another_session() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("bound-alias");
    let (caller, helper) = alias_fixture(&tmp);
    let absolute = tmp.path().join("src/helper.rs");
    let mut state = OverlaySessionState::default();
    let other = InspectOverlayRequest {
        session_id: 10,
        ..caller
    };
    sync_revision(
        &mut state,
        &InspectOverlayRequest {
            session_id: 10,
            ..helper
        },
    )
    .unwrap();
    sync_revision(
        &mut state,
        &InspectOverlayRequest {
            document_path: absolute.to_str().unwrap(),
            ..helper
        },
    )
    .unwrap();
    assert_caller_type(&mut state, &caller, false);
    state.close_overlay(9, "src/sub/../helper.rs").unwrap();
    assert_caller_type(&mut state, &caller, true);
    assert_caller_type(&mut state, &other, false);
    state.close_overlay(10, absolute.to_str().unwrap()).unwrap();
    assert_caller_type(&mut state, &other, true);
}

#[test]
fn pinned_relative_overlays_cannot_follow_an_inspect_to_a_different_workspace() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let first = TempTestDir::new("first-workspace");
    let second = TempTestDir::new("second-workspace");
    let (caller, helper) = alias_fixture(&first);
    let (foreign, _) = alias_fixture(&second);
    let mut state = OverlaySessionState::default();
    sync_revision(&mut state, &helper).unwrap();
    assert_caller_type(&mut state, &caller, false);
    assert!(matches!(
        state.inspect_overlay(&foreign),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    state
        .close_overlay(9, second.path().join("src/helper.rs").to_str().unwrap())
        .unwrap();
    assert_caller_type(&mut state, &caller, false);
    assert_caller_type(
        &mut state,
        &InspectOverlayRequest {
            session_id: 10,
            ..foreign
        },
        true,
    );
}

#[test]
fn pinned_unbound_close_never_selects_one_of_two_workspace_suffixes() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let first = TempTestDir::new("first-suffix");
    let second = TempTestDir::new("second-suffix");
    let (caller, helper) = alias_fixture(&first);
    let mut state = OverlaySessionState::default();
    for tmp in [&first, &second] {
        let absolute = tmp.path().join("src/helper.rs");
        sync_revision(
            &mut state,
            &InspectOverlayRequest {
                document_path: absolute.to_str().unwrap(),
                ..helper
            },
        )
        .unwrap();
    }
    assert!(state.close_overlay(9, helper.document_path).is_err());
    state.close_overlay(9, "src/other.rs").unwrap();
    assert_caller_type(&mut state, &caller, false);
    state.close_overlay(9, helper.document_path).unwrap();
    assert_caller_type(&mut state, &caller, true);
}

#[test]
fn pinned_bound_alias_limit_supersedes_text_until_either_spelling_closes() {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("limit-alias");
    let (caller, helper) = alias_fixture(&tmp);
    let mut state = OverlaySessionState::default();
    sync_revision(&mut state, &helper).unwrap();
    assert_caller_type(&mut state, &caller, false);
    let deep = deep_helper();
    let absolute = tmp.path().join("src/helper.rs");
    let limited = InspectOverlayRequest {
        document_path: absolute.to_str().unwrap(),
        document_version: 5,
        document_text: &deep,
        overlay_hash: SnapshotHash::hash_bytes(deep.as_bytes()),
        ..helper
    };
    sync_revision(&mut state, &limited).unwrap();
    assert!(matches!(
        state.inspect_overlay(&caller).unwrap(),
        AdapterResponse::OverlayResult { complete: false, diagnostics, .. } if diagnostics.is_empty()
    ));
    state.close_overlay(9, helper.document_path).unwrap();
    assert_caller_type(&mut state, &caller, true);
}

fn deep_helper() -> String {
    format!(
        "pub fn value() -> i32 {{ {}42{} }}",
        "(".repeat(257),
        ")".repeat(257)
    )
}

fn assert_unavailable_query_scope(
    state: &mut OverlaySessionState,
    caller: InspectOverlayRequest<'_>,
) {
    assert!(
        query_payload(
            state,
            &InspectOverlayRequest {
                session_id: 10,
                ..caller
            }
        )
        .0
    );
    assert!(
        query_payload(
            state,
            &InspectOverlayRequest {
                query: OverlayQuery::SyntaxDiagnostics,
                ..caller
            }
        )
        .0
    );

    let byte_offset = u32::try_from(caller.document_text.find("value").unwrap()).unwrap();
    let (complete, bytes) = query_payload(
        state,
        &InspectOverlayRequest {
            query: OverlayQuery::Rename {
                byte_offset,
                new_name: "renamed",
            },
            ..caller
        },
    );
    let refusal = RenamePayload::from_payload_bytes(&bytes).unwrap();
    assert!(!complete && refusal.edits.is_empty() && refusal.refusal_reason.is_some());
    assert!(
        state
            .inspect_overlay(&InspectOverlayRequest {
                query: OverlayQuery::References { byte_offset },
                ..caller
            })
            .is_err()
    );
}

fn exercise_unavailable_helper(
    submit: impl FnOnce(&mut OverlaySessionState, &InspectOverlayRequest<'_>),
) {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("overlay-revision");
    let ws = tmp.path().to_str().unwrap();
    let lib = "mod helper;\npub fn caller() -> bool { helper::value() }\n";
    tmp.write("src/lib.rs", lib);
    tmp.write("src/helper.rs", "pub fn value() -> bool { false }");
    let args = empty_str_list();
    let caller = inspect_req(
        10,
        1,
        ws,
        lib,
        true,
        args,
        OverlayQuery::SemanticDiagnostics,
    );
    let first = InspectOverlayRequest {
        document_path: "src/helper.rs",
        ..inspect_req(
            1,
            1,
            ws,
            "pub fn value() -> bool { true }",
            true,
            args,
            OverlayQuery::SyntaxDiagnostics,
        )
    };
    let deep = deep_helper();
    let second = InspectOverlayRequest {
        document_version: 2,
        document_path: "src/./helper.rs",
        ..inspect_req(2, 1, ws, &deep, true, args, OverlayQuery::SyntaxDiagnostics)
    };
    let mut state = OverlaySessionState::default();
    sync_revision(&mut state, &first).unwrap();
    assert!(query_payload(&mut state, &caller).0);

    submit(&mut state, &second);
    assert!(
        matches!(
            state.inspect_overlay(&caller).unwrap(),
            AdapterResponse::OverlayResult { complete: false, diagnostics, .. } if diagnostics.is_empty()
        ),
        "neither the previous bool nor the saved bool is current; a work limit is not a Rust error"
    );
    assert_unavailable_query_scope(&mut state, caller);

    assert!(!query_payload(&mut state, &second).0);
    for stale in [
        first,
        InspectOverlayRequest {
            document_version: 2,
            ..first
        },
    ] {
        assert!(sync_revision(&mut state, &stale).is_err());
        assert!(state.inspect_overlay(&stale).is_err());
    }
    assert!(!query_payload(&mut state, &caller).0);
    let corrected = InspectOverlayRequest {
        document_version: 3,
        ..first
    };
    sync_revision(&mut state, &corrected).unwrap();
    assert!(query_payload(&mut state, &caller).0);
    assert!(state.inspect_overlay(&second).is_err());
    assert!(query_payload(&mut state, &caller).0);
}

#[test]
fn contract_inspect_limit_invalidates_warm_dependents_until_newer_text() {
    exercise_unavailable_helper(|state, second| {
        assert!(matches!(
            state.inspect_overlay(second).unwrap(),
            AdapterResponse::OverlayResult { request_id: 2, document_generation: 1, complete: false, diagnostics, .. }
                if diagnostics.is_empty()
        ));
    });
}

#[test]
fn contract_sync_limit_blocks_dependent_analysis_before_inspection() {
    exercise_unavailable_helper(|state, second| {
        assert!(matches!(
            sync_revision(state, second).unwrap(),
            AdapterResponse::OverlaySynced {
                session_id: 9,
                document_generation: 1
            }
        ));
    });
}

#[test]
fn contract_over_limit_identity_is_validated_before_superseding_open_text() {
    let mut state = OverlaySessionState::default();
    let live = inspect_req(
        1,
        4,
        "",
        "pub struct Live;",
        true,
        empty_str_list(),
        OverlayQuery::DocumentSymbols,
    );
    sync_revision(&mut state, &live).unwrap();
    let deep = deep_helper();
    let next = InspectOverlayRequest {
        document_version: 5,
        ..inspect_req(
            2,
            4,
            "",
            &deep,
            true,
            empty_str_list(),
            OverlayQuery::SyntaxDiagnostics,
        )
    };
    for invalid in [
        InspectOverlayRequest {
            overlay_hash: live.overlay_hash,
            ..next
        },
        InspectOverlayRequest {
            document_generation: 0,
            ..next
        },
        InspectOverlayRequest {
            document_generation: 3,
            ..next
        },
        InspectOverlayRequest {
            document_version: 3,
            ..next
        },
        InspectOverlayRequest {
            document_version: 4,
            ..next
        },
    ] {
        assert!(state.inspect_overlay(&invalid).is_err());
        assert!(sync_revision(&mut state, &invalid).is_err());
        sync_revision(&mut state, &live).unwrap();
    }
}

fn assert_byte_limit_blocks_disk_until_close(
    submit: impl FnOnce(&mut OverlaySessionState, &InspectOverlayRequest<'_>),
) {
    let _guard = TEST_COMPILER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = TempTestDir::new("overlay-byte-limit");
    let ws = tmp.path().to_str().unwrap();
    let lib = "mod helper;\npub fn caller() -> bool { helper::value() }\n";
    tmp.write("src/lib.rs", lib);
    tmp.write("src/helper.rs", "pub fn value() -> bool { true }");
    let oversized = " ".repeat(16 * 1024 * 1024 + 1);
    let caller = inspect_req(
        1,
        1,
        ws,
        lib,
        true,
        empty_str_list(),
        OverlayQuery::SemanticDiagnostics,
    );
    let large = InspectOverlayRequest {
        document_path: "src/helper.rs",
        document_version: 2,
        ..inspect_req(
            2,
            1,
            ws,
            &oversized,
            true,
            empty_str_list(),
            OverlayQuery::SyntaxDiagnostics,
        )
    };
    let first = InspectOverlayRequest {
        document_path: large.document_path,
        ..inspect_req(
            3,
            1,
            ws,
            "pub fn value() -> bool { false }",
            true,
            empty_str_list(),
            OverlayQuery::SyntaxDiagnostics,
        )
    };

    let mut state = OverlaySessionState::default();
    sync_revision(&mut state, &first).unwrap();
    submit(&mut state, &large);
    assert!(!query_payload(&mut state, &caller).0);
    assert!(sync_revision(&mut state, &first).is_err());
    state.close_overlay(9, large.document_path).unwrap();
    assert!(query_payload(&mut state, &caller).0);
    assert!(state.inspect_overlay(&large).is_err());
    assert!(
        sync_revision(
            &mut state,
            &InspectOverlayRequest {
                document_version: 3,
                ..first
            }
        )
        .is_err()
    );
    let reopened = InspectOverlayRequest {
        document_generation: 2,
        ..first
    };
    sync_revision(&mut state, &reopened).unwrap();
    assert!(query_payload(&mut state, &caller).0);
}

#[test]
fn contract_sync_byte_limit_blocks_disk_until_close_and_requires_fresh_generation() {
    assert_byte_limit_blocks_disk_until_close(|state, large| {
        assert!(sync_revision(state, large).is_err());
    });
}

#[test]
fn contract_inspect_byte_limit_blocks_disk_until_close_and_requires_fresh_generation() {
    assert_byte_limit_blocks_disk_until_close(|state, large| {
        assert!(!query_payload(state, large).0);
    });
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
fn rename_evidence_pins_symlinked_overlay_destination() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-alias-rename");
    let saved = "pub fn add() {}\n";
    tmp.write("src/first.rs", saved);
    tmp.write("src/second.rs", saved);
    let helper = tmp.path().join("src/helper.rs");
    std::os::unix::fs::symlink(tmp.path().join("src/first.rs"), &helper).unwrap();
    let lib = "mod helper;\npub fn caller() { helper::add(); }\n";
    tmp.write("src/lib.rs", lib);
    let mut state = OverlaySessionState::default();
    let unsaved_first = "pub fn add() {}\n// unsaved\n";
    state
        .sync_overlay(
            9,
            (1, 1),
            SnapshotHash::hash_bytes(unsaved_first.as_bytes()),
            &tmp.path().join("src/first.rs").display().to_string(),
            unsaved_first,
        )
        .unwrap();
    let mut args_buf = Vec::new();
    let args = str_list_view(
        &["--edition=2024", "--crate-type=lib", "--crabinary-inputs"],
        &mut args_buf,
    );
    let offset = u32::try_from(lib.find("add()").unwrap()).unwrap();
    let (complete, payload) = query_payload(
        &mut state,
        &inspect_req(
            3,
            1,
            tmp.path().to_str().unwrap(),
            lib,
            true,
            args,
            OverlayQuery::Rename {
                byte_offset: offset,
                new_name: "sum",
            },
        ),
    );
    assert!(complete);
    let records = overlay_evidence(&payload);
    let evidence = records
        .get(&(helper.as_os_str().to_owned(), 4))
        .expect("symlinked overlay read evidence");
    assert_eq!(
        evidence[..32],
        *blake3::hash(unsaved_first.as_bytes()).as_bytes()
    );
    let canonical_first = tmp.path().join("src/first.rs").canonicalize().unwrap();
    assert_eq!(
        evidence[32..],
        *blake3::hash(canonical_first.as_os_str().as_encoded_bytes()).as_bytes()
    );
}

#[test]
fn rename_evidence_pins_path_attribute_overlay_destination() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("overlay-path-rename");
    let saved = "pub fn old() {}\n";
    tmp.write("src/a.rs", saved);
    tmp.write("src/b.rs", saved);
    let route = tmp.path().join("src/route.rs");
    std::os::unix::fs::symlink(tmp.path().join("src/a.rs"), &route).unwrap();
    let lib = "#[path=\"route.rs\"] mod m;\npub fn caller() { m::old(); }\n";
    tmp.write("src/lib.rs", lib);
    let mut state = OverlaySessionState::default();
    let unsaved_a = "pub fn old() {}\n// unsaved\n";
    state
        .sync_overlay(
            9,
            (1, 1),
            SnapshotHash::hash_bytes(unsaved_a.as_bytes()),
            &tmp.path().join("src/a.rs").display().to_string(),
            unsaved_a,
        )
        .unwrap();
    let mut args_buf = Vec::new();
    let args = str_list_view(
        &["--edition=2024", "--crate-type=lib", "--crabinary-inputs"],
        &mut args_buf,
    );
    let offset = u32::try_from(lib.find("old()").unwrap()).unwrap();
    let (complete, payload) = query_payload(
        &mut state,
        &inspect_req(
            3,
            1,
            tmp.path().to_str().unwrap(),
            lib,
            true,
            args,
            OverlayQuery::Rename {
                byte_offset: offset,
                new_name: "new",
            },
        ),
    );
    assert!(complete);
    let records = overlay_evidence(&payload);
    let evidence = records
        .get(&(route.as_os_str().to_owned(), 4))
        .expect("path-attribute overlay read evidence");
    assert_eq!(
        evidence[..32],
        *blake3::hash(unsaved_a.as_bytes()).as_bytes()
    );
    let canonical_a = tmp.path().join("src/a.rs").canonicalize().unwrap();
    assert_eq!(
        evidence[32..],
        *blake3::hash(canonical_a.as_os_str().as_encoded_bytes()).as_bytes()
    );
}

fn overlay_evidence(
    payload: &[u8],
) -> std::collections::HashMap<(std::ffi::OsString, u8), Vec<u8>> {
    use crabinary_engine::wire::WireReader;
    use std::os::unix::ffi::OsStrExt;
    let mut reader = WireReader::new(payload);
    assert_eq!(reader.read_exact_slice(8).unwrap(), b"CBINPUT1");
    let mut records = std::collections::HashMap::new();
    for _ in 0..reader.read_u32().unwrap() {
        let path = std::ffi::OsStr::from_bytes(reader.read_bytes().unwrap()).to_owned();
        let kind = reader.read_u8().unwrap();
        let bytes = match kind {
            2 | 3 | 5 => reader.read_array::<32>().unwrap().to_vec(),
            4 => reader.read_array::<64>().unwrap().to_vec(),
            _ => Vec::new(),
        };
        records.insert((path, kind), bytes);
    }
    records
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
