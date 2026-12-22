use super::*;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};

use super::lifecycle::{Id, Phase};
use super::protocol::{read_message, uri};
use super::responses::{Answer, CompilerInputs, DiagnosticInputs, hover, inspection};
use super::session::{EVENT_BACKLOG, Event, SessionSupervisor, Settings, run_loop};
use super::workers::{Job, Operation};
use crate::adapter::{
    AdapterDiagnostic, CompletionItemPayload, CompletionPayload, HoverPayload, LocationsPayload,
    OverlaySpan, RenamePayload, SignatureHelpPayload, SignatureItem, SignatureParam,
    WorkspaceTextEdit, WorkspaceTrust,
};
use crate::codegen_policy::OverlayInspection;
use crate::error::CrabinaryError;
use crate::syntax::{Documents, Snapshot};
use crate::wire::{StrListView, WireWriter};

const SOURCE: &str =
    "fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\nfn main() {\n    let total = add(2, 3);\n}\n";

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("crabinary-lsp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }

    fn file(&self, rel: &str) -> String {
        self.0.join(rel).to_str().unwrap().to_owned()
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
struct InitConfig {
    pull: bool,
    trusted: bool,
    check_on_save: bool,
}

struct JobSlot {
    role: WorkerRole,
    generation: u64,
    job: Arc<Job>,
}

fn send_frame(session: &mut SessionSupervisor<Vec<u8>>, value: &Value) {
    let body = sonic_rs::to_vec(value).unwrap();
    let mut framed = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    framed.extend_from_slice(&body);
    let message = read_message(&mut Cursor::new(framed)).unwrap();
    assert!(session.receive(&message).unwrap());
}

fn drain(session: &mut SessionSupervisor<Vec<u8>>) -> Vec<Value> {
    let bytes = std::mem::take(&mut session.output);
    let mut cursor = Cursor::new(bytes);
    let mut values = Vec::new();
    while let Some(frame) = read_message(&mut cursor) {
        values.push(sonic_rs::from_slice(&frame).unwrap());
    }
    values
}

fn initialize(
    session: &mut SessionSupervisor<Vec<u8>>,
    root: &TempRoot,
    config: InitConfig,
) -> Value {
    let capabilities = if config.pull {
        json!({"textDocument":{"diagnostic":{}}})
    } else {
        json!({})
    };
    send_frame(
        session,
        &json!({
            "jsonrpc":"2.0","id":"init","method":"initialize",
            "params":{
                "rootUri": uri(root.path()),
                "initializationOptions":{
                    "trusted":config.trusted,"checkOnSave":config.check_on_save
                },
                "capabilities":capabilities
            }
        }),
    );
    let mut responses = drain(session);
    assert_eq!(responses.len(), 1);
    responses.remove(0)["result"].clone()
}

fn open_doc(session: &mut SessionSupervisor<Vec<u8>>, file: &str, version: i64, text: &str) {
    send_frame(
        session,
        &json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri(file),"languageId":"rust","version":version,"text":text}}
        }),
    );
}

fn change_doc(session: &mut SessionSupervisor<Vec<u8>>, file: &str, version: i64, text: &str) {
    send_frame(
        session,
        &json!({
            "jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{"textDocument":{"uri":uri(file),"version":version},"contentChanges":[{"text":text}]}
        }),
    );
}

fn close_doc(session: &mut SessionSupervisor<Vec<u8>>, file: &str) {
    send_frame(
        session,
        &json!({
            "jsonrpc":"2.0","method":"textDocument/didClose",
            "params":{"textDocument":{"uri":uri(file)}}
        }),
    );
}

fn request(id: &Value, method: &str, file: &str, extra: Value) -> Value {
    let mut params = extra;
    params["textDocument"] = json!({"uri":uri(file)});
    json!({"jsonrpc":"2.0","id":id.clone(),"method":method,"params":params})
}

fn new_session() -> SessionSupervisor<Vec<u8>> {
    let (events, _receiver) = sync_channel(8);
    SessionSupervisor::scripted(Vec::new(), events)
}

fn dispatch(session: &mut SessionSupervisor<Vec<u8>>) -> Vec<JobSlot> {
    session.schedule().unwrap();
    std::mem::take(&mut session.submitted)
        .into_iter()
        .map(|(role, generation, job)| JobSlot {
            role,
            generation,
            job,
        })
        .collect()
}

fn take_one(session: &mut SessionSupervisor<Vec<u8>>) -> JobSlot {
    let mut jobs = dispatch(session);
    assert_eq!(jobs.len(), 1);
    jobs.remove(0)
}

fn query(session: &mut SessionSupervisor<Vec<u8>>, message: &Value) -> JobSlot {
    send_frame(session, message);
    take_one(session)
}

fn diagnostic_answer(job: &Job, file: &str, message: &str) -> Answer {
    let reply = OverlayInspection {
        request_id: job.seq,
        document_generation: job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: vec![AdapterDiagnostic {
            code: Some("E0001".into()),
            severity: 1,
            message: message.into(),
            file: file.to_owned(),
            byte_start: 0,
            byte_end: 1,
        }],
        payload: Vec::new(),
    };
    inspection(job, reply, None).unwrap()
}

fn finish_diagnostics(
    session: &mut SessionSupervisor<Vec<u8>>,
    slot: &JobSlot,
    file: &str,
    message: &str,
) {
    let answer = diagnostic_answer(&slot.job, file, message);
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
}

fn same_id(response: &Value, id: &Value) -> bool {
    match (response["id"].as_i64(), id.as_i64()) {
        (Some(response_id), Some(expected_id)) => response_id == expected_id,
        _ => response["id"].as_str() == id.as_str(),
    }
}

fn response_for(responses: &[Value], id: &Value) -> Value {
    responses
        .iter()
        .find(|response| same_id(response, id))
        .unwrap()
        .clone()
}

fn byte_of(text: &str, needle: &str) -> u32 {
    u32::try_from(text.find(needle).unwrap()).unwrap()
}

fn position(text: &str, byte: u32) -> Value {
    let end = usize::try_from(byte).unwrap();
    let prefix = &text[..end];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count();
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let character: usize = text[line_start..end].chars().map(char::len_utf16).sum();
    json!({"line":line,"character":character})
}

fn expected_range(text: &str, start: u32, end: u32) -> Value {
    json!({"start":position(text,start),"end":position(text,end)})
}

fn fixture_session(name: &str) -> (TempRoot, String, SessionSupervisor<Vec<u8>>) {
    let root = TempRoot::new(name);
    let file = root.file("src/lib.rs");
    std::fs::create_dir_all(root.0.join("src")).unwrap();
    std::fs::write(&file, SOURCE).unwrap();
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, SOURCE);
    (root, file, session)
}

#[test]
fn full_event_backlog_rejects_requests_without_blocking_cancellation() {
    let (_root, file, mut session) = fixture_session("ingress-overload");
    let (events, receiver) = sync_channel(EVENT_BACKLOG);
    let mut ingress = super::session::Ingress::new(events.clone(), &session);
    for id in 0..34 {
        let frame = sonic_rs::to_vec(&hover_request(id, &file)).unwrap();
        assert!(ingress.admit(&frame, &mut session.output).unwrap());
    }
    assert!(
        ingress
            .admit(
                br#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":0}}"#,
                &mut session.output,
            )
            .unwrap()
    );
    let rejected = drain(&mut session);
    assert_eq!(rejected.len(), 2);
    for (reply, id) in rejected.iter().zip([32, 33]) {
        assert_eq!(reply["id"].as_i64(), Some(id));
        assert_eq!(reply["error"]["code"].as_i64(), Some(-32_802));
    }
    let close = std::thread::spawn(move || events.send(Event::Closed).unwrap());
    run_loop(&mut session, &receiver).unwrap();
    close.join().unwrap();
    let replies = drain(&mut session);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["id"].as_i64(), Some(0));
    assert_eq!(replies[0]["error"]["code"].as_i64(), Some(-32_800));
    assert_eq!(session.submitted.front().unwrap().2.id, Id::Number(1));

    let frame = sonic_rs::to_vec(&hover_request(34, &file)).unwrap();
    assert!(ingress.admit(&frame, &mut session.output).unwrap());
    drop(ingress);
    run_loop(&mut session, &receiver).unwrap();
    for _ in 0..32 {
        let slot = take_one(&mut session);
        session
            .finished(
                slot.role,
                slot.generation,
                slot.job.seq,
                Ok(Answer::Json(json!({"contents":"ready"}))),
            )
            .unwrap();
    }
    assert!(dispatch(&mut session).is_empty());
    let mut replies = drain(&mut session);
    replies.sort_unstable_by_key(|reply| reply["id"].as_i64());
    assert_eq!(replies.len(), 32);
    for (reply, id) in replies.iter().zip((1..32).chain([34])) {
        assert_eq!(reply["id"].as_i64(), Some(id));
        assert_eq!(reply["result"]["contents"].as_str(), Some("ready"));
    }
}

fn push_session(root: &TempRoot) -> SessionSupervisor<Vec<u8>> {
    let mut session = new_session();
    initialize(
        &mut session,
        root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: false,
        },
    );
    session
}

fn hover_request(id: i64, file: &str) -> Value {
    request(
        &json!(id),
        "textDocument/hover",
        file,
        json!({"position":{"line":0,"character":3}}),
    )
}

#[test]
fn saturated_diagnostic_refresh_preserves_every_accepted_request() {
    let root = TempRoot::new("push-overload");
    let a = root.file("lib.rs");
    let b = root.file("b.rs");
    let mut session = push_session(&root);
    open_doc(&mut session, &a, 1, "mod b;\n");
    let first = take_one(&mut session);
    for id in 0..256 {
        send_frame(&mut session, &hover_request(id, &a));
    }
    open_doc(&mut session, &b, 1, "pub fn f() {}\n");
    finish_diagnostics(&mut session, &first, &a, "obsolete");
    for _ in 0..258 {
        let jobs = dispatch(&mut session);
        if jobs.is_empty() {
            break;
        }
        for slot in jobs {
            session
                .finished(
                    slot.role,
                    slot.generation,
                    slot.job.seq,
                    Ok(Answer::Json(json!([]))),
                )
                .unwrap();
        }
    }
    let replies = drain(&mut session);
    let mut ids: Vec<_> = replies.iter().filter_map(|r| r["id"].as_i64()).collect();
    ids.sort_unstable();
    assert_eq!(ids, (0..256).collect::<Vec<_>>());
    for file in [&a, &b] {
        assert!(replies.iter().any(|r| {
            r["params"]["uri"].as_str() == Some(uri(file).as_str())
                && r["params"]["diagnostics"] == json!([])
        }));
    }
}

#[test]
fn syntax_reads_survive_other_edits_but_not_reopening_their_document() {
    let (root, a, mut session) = fixture_session("independent-reads");
    let b = root.file("src/b.rs");
    open_doc(&mut session, &b, 1, "fn b() {}\n");
    let symbols = |id| request(&json!(id), "textDocument/documentSymbol", &a, json!({}));
    let first = query(&mut session, &symbols(1));
    send_frame(&mut session, &symbols(2));
    change_doc(&mut session, &b, 2, "fn changed() {}\n");
    let answer = json!([{"name":"add","kind":12}]);
    for slot in [Some(first), None] {
        let slot = slot.unwrap_or_else(|| take_one(&mut session));
        session
            .finished(
                slot.role,
                slot.generation,
                slot.job.seq,
                Ok(Answer::Json(answer.clone())),
            )
            .unwrap();
    }
    let replies = drain(&mut session);
    for id in [1, 2] {
        assert_eq!(response_for(&replies, &json!(id))["result"], answer);
    }
    let last = query(&mut session, &symbols(3));
    close_doc(&mut session, &a);
    open_doc(&mut session, &a, 1, SOURCE);
    session
        .finished(
            last.role,
            last.generation,
            last.job.seq,
            Ok(Answer::Json(answer)),
        )
        .unwrap();
    assert_eq!(
        drain(&mut session)[0]["error"]["code"].as_i64(),
        Some(-32_801)
    );
}

#[test]
fn editing_a_dependency_replaces_the_published_parent_report() {
    let root = TempRoot::new("push-parent");
    let a = root.file("lib.rs");
    let b = root.file("b.rs");
    let mut session = push_session(&root);
    open_doc(&mut session, &b, 1, "pub fn g() {}\n");
    open_doc(&mut session, &a, 1, "mod b; fn main() { b::f(); }\n");
    for _ in 0..2 {
        let slot = take_one(&mut session);
        let file = slot.job.path.clone();
        finish_diagnostics(&mut session, &slot, &file, "unresolved f");
    }
    let parent = uri(&a);
    assert!(drain(&mut session).iter().any(|r| {
        r["params"]["uri"].as_str() == Some(parent.as_str())
            && r["params"]["diagnostics"][0]["message"].as_str() == Some("unresolved f")
    }));
    change_doc(&mut session, &b, 2, "pub fn f() {}\n");
    for _ in 0..2 {
        for slot in dispatch(&mut session) {
            assert_eq!(slot.job.snapshot[&b].overlay.version(), 2);
            session
                .finished(
                    slot.role,
                    slot.generation,
                    slot.job.seq,
                    Ok(Answer::Json(json!([]))),
                )
                .unwrap();
        }
    }
    assert!(drain(&mut session).iter().any(|r| {
        r["params"]["uri"].as_str() == Some(parent.as_str())
            && r["params"]["version"].as_i64() == Some(1)
            && r["params"]["diagnostics"] == json!([])
    }));
}

#[test]
fn canceled_worker_failures_do_not_isolate_a_reused_request_id() {
    let (_root, file, mut session) = fixture_session("cancel-isolation");
    for _ in 0..3 {
        let slot = query(&mut session, &hover_request(1, &file));
        send_frame(
            &mut session,
            &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":1}}),
        );
        session
            .finished(
                slot.role,
                slot.generation,
                slot.job.seq,
                Err(CrabinaryError::AdapterProtocol {
                    detail: "crash".into(),
                }),
            )
            .unwrap();
        let replies = drain(&mut session);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["error"]["code"].as_i64(), Some(-32_800));
    }
    let slot = query(&mut session, &hover_request(1, &file));
    session
        .finished(
            slot.role,
            slot.generation,
            slot.job.seq,
            Ok(Answer::Json(json!(null))),
        )
        .unwrap();
    assert!(
        drain(&mut session)[0]
            .get("result")
            .is_some_and(JsonValueTrait::is_null)
    );
}

fn compiler_read(file: &str) -> CompilerInputs {
    let mut envelope = Vec::new();
    let mut writer = WireWriter::new(&mut envelope);
    writer.write_raw(b"CBINPUT1");
    writer.write_u32(2);
    writer.write_str(file).unwrap();
    writer.write_u8(2);
    writer.write_raw(blake3::hash(&std::fs::read(file).unwrap()).as_bytes());
    writer.write_str(file).unwrap();
    writer.write_u8(3);
    let resolved = std::fs::canonicalize(file).unwrap();
    writer.write_raw(blake3::hash(resolved.as_os_str().as_encoded_bytes()).as_bytes());
    CompilerInputs::decode(&mut envelope).unwrap()
}

fn overlay_content_inputs(path: &str, content: &str, destination: &Path) -> CompilerInputs {
    let mut envelope = Vec::new();
    let mut writer = WireWriter::new(&mut envelope);
    writer.write_raw(b"CBINPUT1");
    writer.write_u32(1);
    writer.write_str(path).unwrap();
    writer.write_u8(4);
    writer.write_raw(blake3::hash(content.as_bytes()).as_bytes());
    let resolved = destination.canonicalize().unwrap();
    writer.write_raw(blake3::hash(resolved.as_os_str().as_encoded_bytes()).as_bytes());
    CompilerInputs::decode(&mut envelope).unwrap()
}

#[test]
fn a_closed_module_changed_during_analysis_cannot_certify_a_pull_report() {
    let (root, file, mut session) = fixture_session("pull-closed-race");
    change_doc(&mut session, &file, 2, "mod b; fn main() { b::f(); }\n");
    let module = root.file("src/b.rs");
    std::fs::write(&module, "pub fn f() {}\n").unwrap();
    let slot = query(
        &mut session,
        &request(&json!(1), "textDocument/diagnostic", &file, json!({})),
    );
    let inputs = DiagnosticInputs::capture(&slot.job, StrListView::EMPTY).unwrap();
    let reads = compiler_read(&module);
    std::fs::write(&module, "pub fn g() {}\n").unwrap();
    let answer = inputs.finish(
        &slot.job,
        OverlayInspection {
            request_id: slot.job.seq,
            document_generation: slot.job.document().unwrap().overlay.document_generation(),
            complete: true,
            diagnostics: Vec::new(),
            payload: Vec::new(),
        },
        StrListView::EMPTY,
        reads,
    );
    session
        .finished(slot.role, slot.generation, slot.job.seq, answer)
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(1));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
    assert!(response.get("result").is_none());
}

fn pull_empty(
    session: &mut SessionSupervisor<Vec<u8>>,
    file: &str,
    (id, previous): (i64, Option<&str>),
    input: &str,
) -> Value {
    let slot = query(
        session,
        &request(
            &json!(id),
            "textDocument/diagnostic",
            file,
            json!({"previousResultId":previous}),
        ),
    );
    let inputs = DiagnosticInputs::capture(&slot.job, StrListView::EMPTY).unwrap();
    let answer = inputs.finish(
        &slot.job,
        OverlayInspection {
            request_id: slot.job.seq,
            document_generation: slot.job.document().unwrap().overlay.document_generation(),
            complete: true,
            diagnostics: Vec::new(),
            payload: Vec::new(),
        },
        StrListView::EMPTY,
        compiler_read(input),
    );
    session
        .finished(slot.role, slot.generation, slot.job.seq, answer)
        .unwrap();
    drain(session)[0]["result"].clone()
}

#[test]
fn pull_identity_tracks_closed_dependencies_even_with_no_diagnostics() {
    let (root, file, mut session) = fixture_session("pull-closed");
    change_doc(&mut session, &file, 2, "mod b; fn main() { b::f(); }\n");
    let helper = root.file("src/b.rs");
    std::fs::write(&helper, "pub fn f() { let _ = 1; }\n").unwrap();
    let first = pull_empty(&mut session, &file, (1, None), &helper);
    let id = first["resultId"].as_str().unwrap();
    let second = pull_empty(&mut session, &file, (2, Some(id)), &helper);
    assert_eq!(second["kind"].as_str(), Some("unchanged"));
    std::fs::write(&helper, "pub fn f() { let _ = 2; }\n").unwrap();
    let changed = pull_empty(&mut session, &file, (3, Some(id)), &helper);
    assert_eq!(changed["kind"].as_str(), Some("full"));
    assert_eq!(changed["items"], json!([]));
    assert_ne!(changed["resultId"].as_str(), Some(id));
}

#[test]
fn overlay_pull_tracks_same_length_binary_reads_but_not_unrelated_sources() {
    let (root, file, mut session) = fixture_session("overlay-binary");
    let binary = root.file("src/data.bin");
    std::fs::write(&binary, [0xff, 0x00]).unwrap();
    change_doc(
        &mut session,
        &file,
        2,
        "pub const DATA: &[u8; 2] = include_bytes!(\"data.bin\");\n",
    );
    let first = pull_empty(&mut session, &file, (1, None), &binary);
    assert_eq!(first["items"], json!([]));
    let id = first["resultId"].as_str().unwrap();
    std::fs::write(root.file("unrelated.rs"), "fn unused() {}\n").unwrap();
    let unchanged = pull_empty(&mut session, &file, (2, Some(id)), &binary);
    assert_eq!(unchanged["kind"].as_str(), Some("unchanged"));
    std::fs::write(&binary, [0xff, 0x01]).unwrap();
    let changed = pull_empty(&mut session, &file, (3, Some(id)), &binary);
    assert_eq!(changed["kind"].as_str(), Some("full"));
    assert_eq!(changed["items"], json!([]));
    assert_ne!(changed["resultId"].as_str(), Some(id));
}

#[test]
fn push_mode_negotiates_without_pull_provider_and_suppresses_superseded_reports() {
    let root = TempRoot::new("push");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    let capabilities = initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: false,
        },
    );
    assert!(capabilities["capabilities"]["diagnosticProvider"].is_null());
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let first = take_one(&mut session);
    change_doc(&mut session, &file, 2, "fn b() {}\n");
    finish_diagnostics(&mut session, &first, &file, "old");
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    let second = take_one(&mut session);
    finish_diagnostics(&mut session, &second, &file, "new");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0]["method"].as_str(),
        Some("textDocument/publishDiagnostics")
    );
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(2));
    assert_eq!(
        published[0]["params"]["diagnostics"][0]["message"].as_str(),
        Some("new")
    );
    send_frame(
        &mut session,
        &request(&json!("pull"), "textDocument/diagnostic", &file, json!({})),
    );
    let rejected = response_for(&drain(&mut session), &json!("pull"));
    assert_eq!(rejected["error"]["code"].as_i64(), Some(-32_601));
    close_doc(&mut session, &file);
    let cleared = drain(&mut session);
    assert_eq!(
        cleared[0]["params"]["uri"].as_str(),
        Some(uri(&file).as_str())
    );
    assert!(
        cleared[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn pull_mode_negotiates_diagnostic_provider_and_does_not_push() {
    let root = TempRoot::new("pull-negotiate");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    let capabilities = initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    assert!(capabilities["capabilities"]["diagnosticProvider"].is_object());
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    change_doc(&mut session, &file, 2, "fn b() {}\n");
    assert!(dispatch(&mut session).is_empty());
    close_doc(&mut session, &file);
    assert_eq!(drain(&mut session), Vec::<Value>::new());
}

#[test]
fn queued_push_diagnostic_for_superseded_version_is_dropped_before_dispatch() {
    let root = TempRoot::new("push-queued");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    change_doc(&mut session, &file, 2, "fn b() {}\n");
    let slot = take_one(&mut session);
    assert_eq!(slot.job.document().unwrap().overlay.version(), 2);
    finish_diagnostics(&mut session, &slot, &file, "latest");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(2));
    assert_eq!(
        published[0]["params"]["diagnostics"][0]["message"].as_str(),
        Some("latest")
    );
}

#[test]
fn pull_diagnostics_reports_result_id_and_incremental_unchanged_reports() {
    let root = TempRoot::new("pull-incremental");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn broken() {\n");
    let first = query(
        &mut session,
        &request(
            &json!(1),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":null}),
        ),
    );
    finish_diagnostics(&mut session, &first, &file, "broken");
    let first = response_for(&drain(&mut session), &json!(1))["result"].clone();
    assert_eq!(first["kind"].as_str(), Some("full"));
    let first_id = first["resultId"].as_str().unwrap().to_owned();
    assert_eq!(first["items"][0]["message"].as_str(), Some("broken"));
    let second = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":first_id.clone()}),
        ),
    );
    finish_diagnostics(&mut session, &second, &file, "broken");
    let second = response_for(&drain(&mut session), &json!(2))["result"].clone();
    assert_eq!(second["kind"].as_str(), Some("unchanged"));
    assert_eq!(second["resultId"].as_str(), Some(first_id.as_str()));
    assert!(second["items"].is_null());
    change_doc(&mut session, &file, 2, "fn still_broken() {\n");
    let third = query(
        &mut session,
        &request(
            &json!(3),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":first_id}),
        ),
    );
    finish_diagnostics(&mut session, &third, &file, "still broken");
    let third = response_for(&drain(&mut session), &json!(3))["result"].clone();
    assert_eq!(third["kind"].as_str(), Some("full"));
    assert_ne!(third["resultId"].as_str(), first["resultId"].as_str());
    assert_eq!(third["items"][0]["message"].as_str(), Some("still broken"));
}

#[test]
fn pull_ids_ignore_object_order_but_track_nested_diagnostic_data() {
    let root = TempRoot::new("pull-data");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, SOURCE);
    let mut pull = |id: i64, previous: Option<&str>, items: &str| {
        let id = json!(id);
        let slot = query(
            &mut session,
            &request(
                &id,
                "textDocument/diagnostic",
                &file,
                json!({"previousResultId":previous}),
            ),
        );
        let Answer::Diagnostics(_, scope, inputs) = diagnostic_answer(&slot.job, &file, "broken")
        else {
            unreachable!()
        };
        session
            .finished(
                slot.role,
                slot.generation,
                slot.job.seq,
                Ok(Answer::Diagnostics(
                    sonic_rs::from_str(items).unwrap(),
                    scope,
                    inputs,
                )),
            )
            .unwrap();
        response_for(&drain(&mut session), &id)["result"].clone()
    };
    let first = pull(
        1,
        None,
        r#"[{"message":"error","data":{"parts":["ab","c"],"flag":true}}]"#,
    );
    assert_eq!(first["kind"].as_str(), Some("full"));
    let previous = first["resultId"].as_str().unwrap();
    let reordered = pull(
        2,
        Some(previous),
        r#"[{"data":{"flag":true,"parts":["ab","c"]},"message":"error"}]"#,
    );
    assert_eq!(reordered["kind"].as_str(), Some("unchanged"));
    assert_eq!(reordered["resultId"].as_str(), Some(previous));
    for (id, items) in [
        (
            3,
            r#"[{"message":"error","data":{"parts":["c","ab"],"flag":true}}]"#,
        ),
        (
            4,
            r#"[{"message":"error","data":{"parts":["a","bc"],"flag":true}}]"#,
        ),
    ] {
        let changed = pull(id, Some(previous), items);
        assert_eq!(changed["kind"].as_str(), Some("full"));
        assert_ne!(changed["resultId"].as_str(), Some(previous));
    }
}

#[test]
fn pull_diagnostic_result_id_depends_on_dependencies_and_configuration() {
    let root = TempRoot::new("pull-identity");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn broken() {\n");
    let first = query(
        &mut session,
        &request(&json!(1), "textDocument/diagnostic", &file, json!({})),
    );
    finish_diagnostics(&mut session, &first, &file, "broken");
    let initial = response_for(&drain(&mut session), &json!(1))["result"].clone();
    let initial_id = initial["resultId"].as_str().unwrap().to_owned();
    let helper = root.file("src/helper.rs");
    open_doc(&mut session, &helper, 1, "pub fn helper() {}\n");
    let dependent = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":initial_id.clone()}),
        ),
    );
    finish_diagnostics(&mut session, &dependent, &file, "broken");
    let dependent = response_for(&drain(&mut session), &json!(2))["result"].clone();
    assert_eq!(dependent["kind"].as_str(), Some("full"));
    assert_ne!(dependent["resultId"].as_str(), Some(initial_id.as_str()));
    let mut trusted = new_session();
    initialize(
        &mut trusted,
        &root,
        InitConfig {
            pull: true,
            trusted: true,
            check_on_save: false,
        },
    );
    open_doc(&mut trusted, &file, 1, "fn broken() {\n");
    let config = query(
        &mut trusted,
        &request(&json!(3), "textDocument/diagnostic", &file, json!({})),
    );
    finish_diagnostics(&mut trusted, &config, &file, "broken");
    let config = response_for(&drain(&mut trusted), &json!(3))["result"].clone();
    assert_ne!(config["resultId"].as_str(), Some(initial_id.as_str()));
}

#[test]
fn same_version_pull_reopen_changes_result_id_and_excludes_old_reports() {
    let root = TempRoot::new("pull-reopen");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let first = query(
        &mut session,
        &request(&json!(1), "textDocument/diagnostic", &file, json!({})),
    );
    finish_diagnostics(&mut session, &first, &file, "old");
    let old = response_for(&drain(&mut session), &json!(1))["result"].clone();
    let old_id = old["resultId"].as_str().unwrap().to_owned();
    close_doc(&mut session, &file);
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let second = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":old_id.clone()}),
        ),
    );
    finish_diagnostics(&mut session, &second, &file, "new");
    let new = response_for(&drain(&mut session), &json!(2))["result"].clone();
    assert_eq!(new["kind"].as_str(), Some("full"));
    assert_ne!(new["resultId"].as_str(), Some(old_id.as_str()));
    assert_eq!(new["items"][0]["message"].as_str(), Some("new"));
}

#[test]
fn pull_stale_diagnostics_return_error_for_superseded_request() {
    let root = TempRoot::new("pull-stale");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let stale = query(
        &mut session,
        &request(
            &json!(1),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":null}),
        ),
    );
    change_doc(&mut session, &file, 2, "fn b() {}\n");
    finish_diagnostics(&mut session, &stale, &file, "old");
    let stale = response_for(&drain(&mut session), &json!(1));
    assert_eq!(stale["error"]["code"].as_i64(), Some(-32_801));
    let current = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/diagnostic",
            &file,
            json!({"previousResultId":null}),
        ),
    );
    finish_diagnostics(&mut session, &current, &file, "new");
    let current = response_for(&drain(&mut session), &json!(2))["result"].clone();
    assert_eq!(current["kind"].as_str(), Some("full"));
    assert_eq!(current["items"][0]["message"].as_str(), Some("new"));
}

#[test]
fn superseded_generations_and_unsynced_documents_are_excluded_from_diagnostics() {
    let root = TempRoot::new("generations");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let first = take_one(&mut session);
    change_doc(&mut session, &file, 2, "fn b() {}\n");
    finish_diagnostics(&mut session, &first, &file, "old");
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    let second = take_one(&mut session);
    finish_diagnostics(&mut session, &second, &file, "new");
    let published = drain(&mut session);
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(2));
    close_doc(&mut session, &file);
    assert!(
        drain(&mut session)[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    open_doc(&mut session, &file, 1, "fn c() {}\n");
    let reopened_old = take_one(&mut session);
    close_doc(&mut session, &file);
    let _ = drain(&mut session);
    open_doc(&mut session, &file, 1, "fn c() {}\n");
    finish_diagnostics(&mut session, &reopened_old, &file, "old generation");
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    let reopened_new = take_one(&mut session);
    finish_diagnostics(&mut session, &reopened_new, &file, "new generation");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(1));
    assert_eq!(
        published[0]["params"]["diagnostics"][0]["message"].as_str(),
        Some("new generation")
    );
    change_doc(&mut session, &file, 2, "fn d() {}\n");
    let unsynced = take_one(&mut session);
    send_frame(
        &mut session,
        &json!({
            "jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{"textDocument":{"uri":uri(&file)},"contentChanges":[{"text":"fn e() {}\n"}]}
        }),
    );
    assert_eq!(
        drain(&mut session)[0]["method"].as_str(),
        Some("window/logMessage")
    );
    finish_diagnostics(&mut session, &unsynced, &file, "unsynced");
    assert_eq!(drain(&mut session), Vec::<Value>::new());
}

#[test]
fn failure_keys_distinguish_operation_path_and_input() {
    let root = TempRoot::new("failure-keys");
    let file = root.file("src/lib.rs");
    let other = root.file("src/other.rs");
    let settings = Arc::new(Settings {
        root: root.path().to_owned(),
        trust: WorkspaceTrust::Untrusted,
        check_on_save: false,
        pull: false,
        versioned_edits: false,
        features: super::session::Features::default(),
    });
    let mut docs = Documents::default();
    docs.open(file.clone(), 1, "fn a() {}\n".into()).unwrap();
    let first_snapshot = Arc::clone(&docs.open);
    let make = |op: Operation, path: &str, snapshot: Snapshot| Job {
        id: Id::Number(1),
        seq: 1,
        path: path.to_owned(),
        op,
        settings: Arc::clone(&settings),
        snapshot,
        revision: 0,
        submitted: Instant::now(),
    };
    let base = make(Operation::Definition(0), &file, Arc::clone(&first_snapshot));
    let duplicate = make(Operation::Definition(0), &file, Arc::clone(&first_snapshot));
    assert_eq!(base.failure_key(), duplicate.failure_key());
    let operation = make(Operation::Hover(0), &file, Arc::clone(&first_snapshot));
    let path = make(
        Operation::Definition(0),
        &other,
        Arc::clone(&first_snapshot),
    );
    let mut changed = Documents::default();
    changed.open(file.clone(), 1, "fn b() {}\n".into()).unwrap();
    let input = make(Operation::Definition(0), &file, Arc::clone(&changed.open));
    let keys = [
        base.failure_key(),
        operation.failure_key(),
        path.failure_key(),
        input.failure_key(),
    ];
    for (left, key) in keys.iter().enumerate().skip(1) {
        for previous in &keys[..left] {
            assert_ne!(key, previous);
        }
    }
}

#[test]
#[ignore = "subprocess helper for failure_key_tracks_formatter_tool_identity"]
fn failure_key_tool_probe_helper() {
    let Ok(out) = std::env::var("CRABINARY_KEY_PROBE_OUT") else {
        return;
    };
    let settings = Arc::new(Settings {
        root: "/tmp".into(),
        trust: WorkspaceTrust::Untrusted,
        check_on_save: false,
        pull: false,
        versioned_edits: false,
        features: super::session::Features::default(),
    });
    let mut docs = Documents::default();
    docs.open("/tmp/format-probe.rs".into(), 1, "fn a() {}\n".into())
        .unwrap();
    let job = Job {
        id: Id::Number(1),
        seq: 1,
        path: "/tmp/format-probe.rs".into(),
        op: Operation::Format,
        settings,
        snapshot: Arc::clone(&docs.open),
        revision: 0,
        submitted: Instant::now(),
    };
    std::fs::write(out, job.failure_key().to_string()).unwrap();
}

fn run_format_probe(bin: &Path, out: &Path) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "lsp::session_cases::failure_key_tool_probe_helper",
            "--test-threads=1",
        ])
        .env("PATH", bin)
        .env("CRABINARY_KEY_PROBE_OUT", out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("failure-key probe timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success());
}

#[test]
fn failure_key_tracks_formatter_tool_identity() {
    let root = TempRoot::new("format-tool");
    let bin = root.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let rustfmt = bin.join("rustfmt");
    std::fs::write(&rustfmt, "probe-a").unwrap();
    let first_out = root.0.join("first.key");
    let second_out = root.0.join("second.key");
    let third_out = root.0.join("third.key");
    run_format_probe(&bin, &first_out);
    run_format_probe(&bin, &second_out);
    let first = std::fs::read_to_string(&first_out).unwrap();
    assert_eq!(first, std::fs::read_to_string(&second_out).unwrap());
    std::fs::write(&rustfmt, "probe-b-with-different-length").unwrap();
    run_format_probe(&bin, &third_out);
    assert_ne!(first, std::fs::read_to_string(&third_out).unwrap());
}

#[test]
fn supervisor_isolates_repeated_failures_and_resets_when_input_changes() {
    let root = TempRoot::new("isolation");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let pos = json!({"position":{"line":0,"character":0}});
    let crash = || -> Result<Answer, CrabinaryError> {
        Err(CrabinaryError::AdapterProtocol {
            detail: "crash".into(),
        })
    };
    let first = query(
        &mut session,
        &request(&json!("r1"), "textDocument/definition", &file, pos.clone()),
    );
    session
        .finished(first.role, first.generation, first.job.seq, crash())
        .unwrap();
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    let retry = take_one(&mut session);
    assert_eq!(retry.job.seq, first.job.seq);
    assert_ne!(retry.generation, first.generation);
    session
        .finished(retry.role, retry.generation, retry.job.seq, crash())
        .unwrap();
    let failed = response_for(&drain(&mut session), &json!("r1"));
    assert_eq!(failed["error"]["code"].as_i64(), Some(-32_803));
    let second = query(
        &mut session,
        &request(&json!("r2"), "textDocument/definition", &file, pos.clone()),
    );
    session
        .finished(second.role, second.generation, second.job.seq, crash())
        .unwrap();
    let third = response_for(&drain(&mut session), &json!("r2"));
    assert_eq!(third["error"]["code"].as_i64(), Some(-32_803));
    send_frame(
        &mut session,
        &request(&json!("r3"), "textDocument/definition", &file, pos.clone()),
    );
    session.schedule().unwrap();
    assert!(session.submitted.is_empty());
    let isolated = response_for(&drain(&mut session), &json!("r3"));
    assert_eq!(isolated["error"]["code"].as_i64(), Some(-32_803));
    assert!(
        isolated["error"]["message"]
            .as_str()
            .unwrap()
            .contains("isolated")
    );
    send_frame(
        &mut session,
        &request(&json!("h1"), "textDocument/hover", &file, pos.clone()),
    );
    let hover = take_one(&mut session);
    assert!(matches!(&hover.job.op, Operation::Hover(_)));
    session
        .finished(
            hover.role,
            hover.generation,
            hover.job.seq,
            Ok(Answer::Json(json!(null))),
        )
        .unwrap();
    let hover_response = response_for(&drain(&mut session), &json!("h1"));
    assert!(hover_response["result"].is_null());
    change_doc(&mut session, &file, 2, "fn changed() {}\n");
    let recovered = query(
        &mut session,
        &request(&json!("r4"), "textDocument/definition", &file, pos),
    );
    session
        .finished(
            recovered.role,
            recovered.generation,
            recovered.job.seq,
            Ok(Answer::Json(json!([]))),
        )
        .unwrap();
    let recovered = response_for(&drain(&mut session), &json!("r4"));
    assert!(recovered["result"].as_array().is_some());
}

#[test]
fn supervisor_honors_failure_ages_before_isolation() {
    let root = TempRoot::new("failure-ages");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let pos = json!({"position":{"line":0,"character":0}});
    let crash = || -> Result<Answer, CrabinaryError> {
        Err(CrabinaryError::AdapterProtocol {
            detail: "crash".into(),
        })
    };
    let first = query(
        &mut session,
        &request(&json!("r1"), "textDocument/definition", &file, pos.clone()),
    );
    session.clock_offset = Duration::ZERO;
    session
        .finished(first.role, first.generation, first.job.seq, crash())
        .unwrap();
    let retry = take_one(&mut session);
    session.clock_offset = Duration::from_secs(30);
    session
        .finished(retry.role, retry.generation, retry.job.seq, crash())
        .unwrap();
    let _ = response_for(&drain(&mut session), &json!("r1"));
    let second = query(
        &mut session,
        &request(&json!("r2"), "textDocument/definition", &file, pos),
    );
    session.clock_offset = Duration::from_secs(61);
    session
        .finished(second.role, second.generation, second.job.seq, crash())
        .unwrap();
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    let retry = take_one(&mut session);
    assert_eq!(retry.job.seq, second.job.seq);
    session.clock_offset = Duration::from_secs(62);
    session
        .finished(
            retry.role,
            retry.generation,
            retry.job.seq,
            Ok(Answer::Json(json!([]))),
        )
        .unwrap();
    let _ = response_for(&drain(&mut session), &json!("r2"));
    let third = query(
        &mut session,
        &request(
            &json!("r3"),
            "textDocument/definition",
            &file,
            json!({"position":{"line":0,"character":0}}),
        ),
    );
    assert_eq!(third.job.id, Id::String("r3".into()));
}

#[test]
fn overload_queue_and_lifecycle_record_preserve_document_state() {
    let root = TempRoot::new("overload");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let pos = json!({"position":{"line":0,"character":0}});
    let running = query(
        &mut session,
        &request(&json!("run"), "textDocument/definition", &file, pos.clone()),
    );
    for index in 0..256 {
        send_frame(
            &mut session,
            &request(&json!(index), "textDocument/definition", &file, pos.clone()),
        );
    }
    send_frame(
        &mut session,
        &request(&json!(256), "textDocument/definition", &file, pos),
    );
    let overflow = response_for(&drain(&mut session), &json!(256));
    assert_eq!(overflow["error"]["code"].as_i64(), Some(-32_802));
    let queued = session.requests.record(&Id::Number(0)).unwrap();
    assert_eq!(queued.phase, Phase::Pending);
    assert_eq!(queued.documents.len(), 1);
    assert_eq!(queued.documents[0].path, file);
    assert_eq!(queued.documents[0].version, 1);
    assert_eq!(queued.documents[0].generation, 1);
    assert_eq!(
        queued.settings,
        session.settings.as_ref().unwrap().fingerprint()
    );
    send_frame(
        &mut session,
        &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":5}}),
    );
    let canceled_queued = response_for(&drain(&mut session), &json!(5));
    assert_eq!(canceled_queued["error"]["code"].as_i64(), Some(-32_800));
    assert!(session.requests.record(&Id::Number(5)).is_none());
    send_frame(
        &mut session,
        &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":"run"}}),
    );
    let canceled_running = response_for(&drain(&mut session), &json!("run"));
    assert_eq!(canceled_running["error"]["code"].as_i64(), Some(-32_800));
    session
        .finished(
            running.role,
            running.generation,
            running.job.seq,
            Ok(Answer::Json(json!([]))),
        )
        .unwrap();
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    let next = take_one(&mut session);
    assert_eq!(next.job.id, Id::Number(0));
    let active = session.requests.record(&Id::Number(0)).unwrap();
    assert_eq!(
        active.phase,
        Phase::Running {
            generation: next.generation,
            retried: false
        }
    );
    assert_eq!(active.documents[0].generation, 1);
    session
        .finished(
            next.role,
            next.generation,
            next.job.seq,
            Ok(Answer::Json(json!([]))),
        )
        .unwrap();
    let answered = response_for(&drain(&mut session), &json!(0));
    assert!(answered["result"].as_array().is_some());
    assert!(session.requests.record(&Id::Number(0)).is_none());
}

#[test]
fn event_backlog_processes_frames_in_order_without_loss() {
    let (events, receiver) = sync_channel(EVENT_BACKLOG);
    let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
    let producer = std::thread::spawn(move || {
        for index in 0..48 {
            let body = sonic_rs::to_vec(&json!({
                "jsonrpc":"2.0","id":index,"method":"textDocument/definition","params":{}
            }))
            .unwrap();
            events.send(Event::Input(body)).unwrap();
        }
        events.send(Event::Closed).unwrap();
    });
    run_loop(&mut session, &receiver).unwrap();
    producer.join().unwrap();
    let responses = drain(&mut session);
    assert_eq!(responses.len(), 48);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(response["id"].as_i64(), Some(i64::try_from(index).unwrap()));
        assert_eq!(response["error"]["code"].as_i64(), Some(-32_002));
    }
}

#[test]
fn definition_fixture_returns_locations_over_framed_stdio() {
    let (_root, file, mut session) = fixture_session("definition");
    let call = byte_of(SOURCE, "add(2");
    let slot = query(
        &mut session,
        &request(
            &json!(1),
            "textDocument/definition",
            &file,
            json!({"position":position(SOURCE, call)}),
        ),
    );
    assert_eq!(slot.role, WorkerRole::Semantic);
    assert!(matches!(&slot.job.op, Operation::Definition(_)));
    let start = byte_of(SOURCE, "add");
    let payload = LocationsPayload(vec![OverlaySpan {
        file: file.clone(),
        byte_start: start,
        byte_end: start + 3,
    }])
    .to_payload_bytes()
    .unwrap();
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: Vec::new(),
        payload,
    };
    let answer = inspection(&slot.job, reply, None).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(1));
    assert_eq!(
        response["result"],
        json!([{"uri":uri(&file),"range":expected_range(SOURCE,start,start+3)}])
    );
}

#[test]
fn hover_fixture_returns_contents_and_range_over_framed_stdio() {
    let (_root, file, mut session) = fixture_session("hover");
    let call = byte_of(SOURCE, "add(2");
    let slot = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/hover",
            &file,
            json!({"position":position(SOURCE, call)}),
        ),
    );
    assert!(matches!(&slot.job.op, Operation::Hover(_)));
    let start = byte_of(SOURCE, "add");
    let payload = HoverPayload {
        contents: Some("pub fn add(a: u32, b: u32) -> u32".into()),
        span: Some(OverlaySpan {
            file: file.clone(),
            byte_start: start,
            byte_end: start + 3,
        }),
    };
    let answer = hover(slot.job.document().unwrap(), payload).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert_eq!(
        response["result"],
        json!({
            "contents":{"kind":"plaintext","value":"pub fn add(a: u32, b: u32) -> u32"},
            "range":expected_range(SOURCE,start,start+3)
        })
    );
}

#[test]
fn completion_fixture_returns_items_and_incomplete_flag_over_framed_stdio() {
    let (_root, file, mut session) = fixture_session("completion");
    let call = byte_of(SOURCE, "add(2");
    let slot = query(
        &mut session,
        &request(
            &json!(3),
            "textDocument/completion",
            &file,
            json!({"position":position(SOURCE, call)}),
        ),
    );
    assert!(matches!(&slot.job.op, Operation::Completion(_)));
    let payload = CompletionPayload {
        is_incomplete: true,
        items: vec![CompletionItemPayload {
            label: "add".into(),
            detail: Some("fn(u32, u32) -> u32".into()),
            kind: 3,
            insert_text: Some("add".into()),
            sort_key: "0001".into(),
        }],
    };
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: Vec::new(),
        payload: payload.to_payload_bytes().unwrap(),
    };
    let answer = inspection(&slot.job, reply, None).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(3));
    assert_eq!(
        response["result"],
        json!({
            "isIncomplete":true,
            "items":[{
                "label":"add","kind":3,"sortText":"0001",
                "detail":"fn(u32, u32) -> u32","insertText":"add"
            }]
        })
    );
}

#[test]
fn references_fixture_returns_locations_over_framed_stdio() {
    let (_root, file, mut session) = fixture_session("references");
    let call = byte_of(SOURCE, "add(2");
    let start = byte_of(SOURCE, "add");
    let slot = query(
        &mut session,
        &request(
            &json!(4),
            "textDocument/references",
            &file,
            json!({"position":position(SOURCE, call),"context":{"includeDeclaration":true}}),
        ),
    );
    assert!(matches!(&slot.job.op, Operation::References { .. }));
    let payload = LocationsPayload(vec![
        OverlaySpan {
            file: file.clone(),
            byte_start: start,
            byte_end: start + 3,
        },
        OverlaySpan {
            file: file.clone(),
            byte_start: call,
            byte_end: call + 3,
        },
    ]);
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: Vec::new(),
        payload: payload.to_payload_bytes().unwrap(),
    };
    let answer = inspection(&slot.job, reply, None).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(4));
    assert_eq!(
        response["result"],
        json!([
            {"uri":uri(&file),"range":expected_range(SOURCE,start,start+3)},
            {"uri":uri(&file),"range":expected_range(SOURCE,call,call+3)}
        ])
    );
}

#[test]
fn signature_help_fixture_returns_active_signature_over_framed_stdio() {
    let (_root, file, mut session) = fixture_session("signature");
    let call = byte_of(SOURCE, "add(2");
    let slot = query(
        &mut session,
        &request(
            &json!(5),
            "textDocument/signatureHelp",
            &file,
            json!({"position":position(SOURCE, call + 4)}),
        ),
    );
    assert!(matches!(&slot.job.op, Operation::Signature(_)));
    let label = "fn add(a: u32, b: u32) -> u32";
    let first = label.find("a: u32").unwrap();
    let second = label.find("b: u32").unwrap();
    let payload = SignatureHelpPayload {
        signatures: vec![SignatureItem {
            label: label.into(),
            documentation: Some("Add two numbers".into()),
            params: vec![
                SignatureParam {
                    label_start: u32::try_from(first).unwrap(),
                    label_end: u32::try_from(first + "a: u32".len()).unwrap(),
                },
                SignatureParam {
                    label_start: u32::try_from(second).unwrap(),
                    label_end: u32::try_from(second + "b: u32".len()).unwrap(),
                },
            ],
        }],
        active_signature: 0,
        active_parameter: 1,
    };
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: Vec::new(),
        payload: payload.to_payload_bytes().unwrap(),
    };
    let answer = inspection(&slot.job, reply, None).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(5));
    assert_eq!(
        response["result"],
        json!({
            "signatures":[{
                "label":label,"documentation":"Add two numbers",
                "parameters":[{"label":"a: u32"},{"label":"b: u32"}]
            }],
            "activeSignature":0,"activeParameter":1
        })
    );
}

#[test]
fn unavailable_saved_diagnostics_do_not_clear_the_current_overlay_report() {
    let root = TempRoot::new("external");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: true,
            check_on_save: true,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    send_frame(
        &mut session,
        &json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":uri(&file)}}}),
    );
    let jobs = dispatch(&mut session);
    assert_eq!(jobs.len(), 2);
    let diagnostic = jobs
        .iter()
        .find(|slot| matches!(slot.job.op, Operation::Diagnostic))
        .unwrap();
    let check = jobs
        .iter()
        .find(|slot| slot.role == WorkerRole::External)
        .unwrap();
    finish_diagnostics(&mut session, diagnostic, &file, "syntax");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(1));
    session
        .finished(
            check.role,
            check.generation,
            check.job.seq,
            Ok(Answer::Json(json!(null))),
        )
        .unwrap();
    assert_eq!(drain(&mut session), Vec::<Value>::new());
    send_frame(
        &mut session,
        &json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":uri(&file)}}}),
    );
    let failed_check = take_one(&mut session);
    assert_eq!(failed_check.role, WorkerRole::External);
    session
        .finished(
            failed_check.role,
            failed_check.generation,
            failed_check.job.seq,
            Err(CrabinaryError::AdapterProtocol {
                detail: "check failed".into(),
            }),
        )
        .unwrap();
    let logged = drain(&mut session);
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0]["method"].as_str(), Some("window/logMessage"));
}

#[test]
fn untrusted_workspace_never_schedules_external_check_on_save() {
    let root = TempRoot::new("external-untrusted");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: true,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    send_frame(
        &mut session,
        &json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":uri(&file)}}}),
    );
    let jobs = dispatch(&mut session);
    assert_eq!(jobs.len(), 1);
    assert!(matches!(jobs[0].job.op, Operation::Diagnostic));
}

#[test]
fn document_uris_normalize_before_storage_and_diagnostics_matching() {
    let root = TempRoot::new("uri-normalize");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: false,
        },
    );
    let encoded_uri = format!("file://{}/src/./%6cib.rs", root.path());
    assert_ne!(encoded_uri, uri(&file));
    send_frame(
        &mut session,
        &json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":encoded_uri.clone(),"languageId":"rust","version":1,"text":"fn a() {}\n"}}
        }),
    );
    let first = take_one(&mut session);
    assert_eq!(first.job.path, file);
    finish_diagnostics(&mut session, &first, &file, "normalized");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0]["method"].as_str(),
        Some("textDocument/publishDiagnostics")
    );
    assert_eq!(
        published[0]["params"]["uri"].as_str(),
        Some(uri(&file).as_str())
    );
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(1));
    assert_eq!(
        published[0]["params"]["diagnostics"][0]["message"].as_str(),
        Some("normalized")
    );
    change_doc(&mut session, &file, 2, "fn b() {}\n");
    let second = take_one(&mut session);
    assert_eq!(second.job.path, file);
    assert_eq!(second.job.document().unwrap().overlay.version(), 2);
    finish_diagnostics(&mut session, &second, &file, "still normalized");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0]["params"]["uri"].as_str(),
        Some(uri(&file).as_str())
    );
    assert_eq!(published[0]["params"]["version"].as_i64(), Some(2));
    send_frame(
        &mut session,
        &json!({
            "jsonrpc":"2.0","method":"textDocument/didClose",
            "params":{"textDocument":{"uri":encoded_uri}}
        }),
    );
    let cleared = drain(&mut session);
    assert_eq!(
        cleared[0]["params"]["uri"].as_str(),
        Some(uri(&file).as_str())
    );
    assert!(
        cleared[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn incomplete_rename_analysis_maps_to_incomplete_error() {
    let root = TempRoot::new("rename-incomplete");
    let file = root.file("src/lib.rs");
    std::fs::create_dir_all(root.0.join("src")).unwrap();
    std::fs::write(&file, SOURCE).unwrap();
    let mut session = new_session();
    send_frame(
        &mut session,
        &json!({
            "jsonrpc":"2.0","id":"init","method":"initialize",
            "params":{
                "rootUri":uri(root.path()),
                "capabilities":{"workspace":{"workspaceEdit":{"documentChanges":true}}}
            }
        }),
    );
    assert_eq!(drain(&mut session).len(), 1);
    open_doc(&mut session, &file, 1, SOURCE);
    let diagnostic = take_one(&mut session);
    assert!(matches!(diagnostic.job.op, Operation::Diagnostic));
    finish_diagnostics(&mut session, &diagnostic, &file, "syntax");
    let published = drain(&mut session);
    assert_eq!(published.len(), 1);
    let slot = query(
        &mut session,
        &request(
            &json!(6),
            "textDocument/rename",
            &file,
            json!({"position":position(SOURCE, byte_of(SOURCE, "add")),"newName":"sum"}),
        ),
    );
    let payload = RenamePayload {
        edits: Vec::new(),
        refusal_reason: Some("analysis is incomplete".into()),
    };
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: false,
        diagnostics: Vec::new(),
        payload: payload.to_payload_bytes().unwrap(),
    };
    let result = inspection(&slot.job, reply, None);
    assert!(matches!(
        &result,
        Err(CrabinaryError::Protocol { code: -32_803, message })
            if message == "analysis is incomplete"
    ));
    session
        .finished(slot.role, slot.generation, slot.job.seq, result)
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(6));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_803));
    assert_eq!(
        response["error"]["message"].as_str(),
        Some("analysis is incomplete")
    );
}

#[test]
fn background_diagnostic_from_older_snapshot_is_superseded_after_newer_dispatch() {
    let root = TempRoot::new("snapshot-order");
    let a = root.file("src/a.rs");
    let b = root.file("src/b.rs");
    std::fs::create_dir_all(root.0.join("src")).unwrap();
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: false,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &a, 1, "fn a() {}\n");
    let busy = take_one(&mut session);
    change_doc(&mut session, &a, 2, "fn a2() {}\n");
    open_doc(&mut session, &b, 1, "fn b() {}\n");
    send_frame(
        &mut session,
        &request(&json!("sym"), "textDocument/documentSymbol", &b, json!({})),
    );
    send_frame(
        &mut session,
        &request(
            &json!("hover"),
            "textDocument/hover",
            &b,
            json!({"position":{"line":0,"character":3}}),
        ),
    );
    finish_diagnostics(&mut session, &busy, &a, "busy");
    let mut order = Vec::new();
    for _ in 0..8 {
        let jobs = dispatch(&mut session);
        if jobs.is_empty() {
            break;
        }
        for slot in jobs {
            order.push(slot.job.snapshot.contains_key(&b));
            if matches!(&slot.job.op, Operation::Diagnostic) {
                let path = slot.job.path.clone();
                finish_diagnostics(&mut session, &slot, &path, "done");
            } else {
                session
                    .finished(
                        slot.role,
                        slot.generation,
                        slot.job.seq,
                        Ok(Answer::Json(json!([]))),
                    )
                    .unwrap();
            }
        }
    }
    assert!(
        order.windows(2).all(|pair| pair[0] <= pair[1]),
        "older snapshot dispatched after newer one"
    );
    let messages = drain(&mut session);
    let a_uri = uri(&a);
    let reports = messages
        .iter()
        .filter(|message| message["params"]["uri"].as_str() == Some(a_uri.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["params"]["version"].as_i64(), Some(2));
    assert_eq!(
        reports[0]["params"]["diagnostics"][0]["message"].as_str(),
        Some("done")
    );
}

#[test]
fn failure_keys_group_cursor_and_rename_variants_of_one_operation() {
    let root = TempRoot::new("key-variants");
    let file = root.file("src/lib.rs");
    let settings = Arc::new(Settings {
        root: root.path().to_owned(),
        trust: WorkspaceTrust::Untrusted,
        check_on_save: false,
        pull: false,
        versioned_edits: false,
        features: super::session::Features::default(),
    });
    let mut docs = Documents::default();
    docs.open(file.clone(), 1, "fn a() {}\n".into()).unwrap();
    let snapshot = Arc::clone(&docs.open);
    let make = |op: Operation| Job {
        id: Id::Number(1),
        seq: 1,
        path: file.clone(),
        op,
        settings: Arc::clone(&settings),
        snapshot: Arc::clone(&snapshot),
        revision: 0,
        submitted: Instant::now(),
    };
    assert_eq!(
        make(Operation::Definition(5)).failure_key(),
        make(Operation::Definition(10)).failure_key()
    );
    assert_eq!(
        make(Operation::Rename(1, "a".into())).failure_key(),
        make(Operation::Rename(9, "b".into())).failure_key()
    );
}

#[test]
fn failure_keys_include_closed_workspace_files_for_checks() {
    let root = TempRoot::new("check-key");
    let file = root.file("src/lib.rs");
    let other = root.file("src/other.rs");
    std::fs::create_dir_all(root.0.join("src")).unwrap();
    std::fs::write(&file, "fn a() {}\n").unwrap();
    std::fs::write(&other, "pub fn a() {}\n").unwrap();
    let settings = Arc::new(Settings {
        root: root.path().to_owned(),
        trust: WorkspaceTrust::Untrusted,
        check_on_save: false,
        pull: false,
        versioned_edits: false,
        features: super::session::Features::default(),
    });
    let mut docs = Documents::default();
    docs.open(file.clone(), 1, "fn a() {}\n".into()).unwrap();
    let job = Job {
        id: Id::Number(1),
        seq: 1,
        path: file.clone(),
        op: Operation::Check,
        settings: Arc::clone(&settings),
        snapshot: Arc::clone(&docs.open),
        revision: 0,
        submitted: Instant::now(),
    };
    let key_before = job.failure_key();
    assert_eq!(key_before, job.failure_key());
    std::fs::write(&other, "pub fn value() -> i32 { 1 }\n").unwrap();
    let key_after = job.failure_key();
    assert_ne!(key_before, key_after);
}

#[test]
fn repeated_failures_at_different_cursors_share_one_isolation_record() {
    let root = TempRoot::new("cursor-isolation");
    let file = root.file("src/lib.rs");
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: false,
            check_on_save: false,
        },
    );
    open_doc(&mut session, &file, 1, "fn a() {}\n");
    let crash = || -> Result<Answer, CrabinaryError> {
        Err(CrabinaryError::AdapterProtocol {
            detail: "crash".into(),
        })
    };
    let at = |character: i64| json!({"position":{"line":0,"character":character}});
    let first = query(
        &mut session,
        &request(&json!("r1"), "textDocument/definition", &file, at(0)),
    );
    session
        .finished(first.role, first.generation, first.job.seq, crash())
        .unwrap();
    let retry = take_one(&mut session);
    session
        .finished(retry.role, retry.generation, retry.job.seq, crash())
        .unwrap();
    let _ = response_for(&drain(&mut session), &json!("r1"));
    let second = query(
        &mut session,
        &request(&json!("r2"), "textDocument/definition", &file, at(3)),
    );
    session
        .finished(second.role, second.generation, second.job.seq, crash())
        .unwrap();
    assert!(
        dispatch(&mut session).is_empty(),
        "moving the cursor reset the retry budget"
    );
    let failed = response_for(&drain(&mut session), &json!("r2"));
    assert_eq!(failed["error"]["code"].as_i64(), Some(-32_803));
    send_frame(
        &mut session,
        &request(&json!("r3"), "textDocument/definition", &file, at(6)),
    );
    session.schedule().unwrap();
    assert!(session.submitted.is_empty());
    let isolated = response_for(&drain(&mut session), &json!("r3"));
    assert!(
        isolated["error"]["message"]
            .as_str()
            .unwrap()
            .contains("isolated")
    );
}

fn edit_session(root: &TempRoot, file: &str) -> SessionSupervisor<Vec<u8>> {
    let mut session = new_session();
    send_frame(
        &mut session,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{
                "rootUri":uri(root.path()),"initializationOptions":{"trusted":true},
                "capabilities":{
                    "workspace":{"workspaceEdit":{"documentChanges":true}},
                    "textDocument":{"diagnostic":{},"codeAction":{
                        "codeActionLiteralSupport":{"codeActionKind":{"valueSet":["quickfix"]}}
                    }}
                }
            }
        }),
    );
    let reply = drain(&mut session);
    assert!(!reply[0]["result"]["capabilities"]["codeActionProvider"].is_null());
    open_doc(&mut session, file, 4, SOURCE);
    session
}

#[test]
fn rename_rejects_an_in_root_retarget_and_retries_a_closed_source_race() {
    let root = TempRoot::new("rename-retarget");
    let first = root.file("first.rs");
    let second = root.file("second.rs");
    let file = root.file("linked.rs");
    std::fs::write(&first, SOURCE).unwrap();
    std::fs::write(&second, SOURCE).unwrap();
    std::os::unix::fs::symlink(&first, &file).unwrap();
    let mut session = edit_session(&root, &file);
    let request = request(
        &json!(2),
        "textDocument/rename",
        &file,
        json!({"position":{"line":0,"character":3},"newName":"sum"}),
    );
    let slot = query(&mut session, &request);
    let answer = Answer::Rename(
        Ok(RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: file.clone(),
                expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                byte_start: 3,
                byte_end: 6,
                new_text: "sum".into(),
            }],
            refusal_reason: None,
        }),
        CompilerInputs::default(),
    );
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&second, &file).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    assert_eq!(
        drain(&mut session)[0]["error"]["code"].as_i64(),
        Some(-32_801)
    );

    let slot = query(&mut session, &request);
    let answer = Answer::Rename(
        Ok(RenamePayload {
            edits: Vec::new(),
            refusal_reason: Some("conflict".into()),
        }),
        compiler_read(&first),
    );
    std::fs::write(&first, SOURCE.replace("add", "sum")).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    assert_eq!(
        drain(&mut session)[0]["error"]["code"].as_i64(),
        Some(-32_801)
    );
}

#[test]
fn rename_rechecks_non_rust_extensions_even_outside_the_edit_targets() {
    let root = TempRoot::new("closed-edit-input");
    let file = root.file("lib.rs");
    let module = root.file("helper.inc");
    let source = "#[path=\"helper.inc\"] mod helper;\nfn add() {}\n";
    std::fs::write(&file, source).unwrap();
    std::fs::write(&module, "fn other() {}\n").unwrap();
    let mut session = edit_session(&root, &file);
    change_doc(&mut session, &file, 5, source);
    let start = byte_of(source, "add");
    for id in [2, 3] {
        let slot = query(
            &mut session,
            &request(
                &json!(id),
                "textDocument/rename",
                &file,
                json!({"position":position(source, start),"newName":"sum"}),
            ),
        );
        let answer = Answer::Rename(
            Ok(RenamePayload {
                edits: vec![WorkspaceTextEdit {
                    file: file.clone(),
                    expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                    byte_start: start,
                    byte_end: start + 3,
                    new_text: "sum".into(),
                }],
                refusal_reason: None,
            }),
            compiler_read(&module),
        );
        if id == 2 {
            std::fs::write(root.file("unrelated.rs"), "fn other() {}\n").unwrap();
        } else {
            std::fs::write(&module, "fn call() { crate::add(); }\n").unwrap();
        }
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(id));
        if id == 2 {
            let document = &response["result"]["documentChanges"][0];
            assert_eq!(document["textDocument"]["version"].as_i64(), Some(5));
            assert_eq!(document["edits"][0]["newText"].as_str(), Some("sum"));
        } else {
            assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
            assert!(response.get("result").is_none());
        }
    }
}

#[test]
fn code_actions_reject_an_alias_retargeted_to_identical_bytes() {
    let root = TempRoot::new("closed-action-alias");
    let file = root.file("lib.rs");
    let alias = root.file("target/helper.inc");
    std::fs::create_dir(root.file("target")).unwrap();
    let first = root.file("target/first");
    let second = root.file("target/second");
    std::fs::write(&first, "fn other() {}\n").unwrap();
    std::fs::write(&second, "fn other() {}\n").unwrap();
    std::os::unix::fs::symlink(&first, &alias).unwrap();
    let source = "fn add() {}\n#[path=\"target/helper.inc\"] mod helper;\n";
    std::fs::write(&file, source).unwrap();
    let mut session = edit_session(&root, &file);
    change_doc(&mut session, &file, 5, source);
    let slot = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/codeAction",
            &file,
            json!({"range":expected_range(source, 0, 6),"context":{"diagnostics":[],"only":["quickfix"]}}),
        ),
    );
    let edit = WorkspaceTextEdit {
        file: file.clone(),
        expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
        byte_start: 3,
        byte_end: 3,
        new_text: "_".into(),
    };
    let answer = Answer::Actions(vec![("Prefix".into(), vec![edit])], compiler_read(&alias));
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&second, &alias).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
    assert!(response.get("result").is_none());
}

#[test]
fn rename_rejects_a_new_integration_target_created_after_dispatch() {
    let root = TempRoot::new("rename-discovery");
    std::fs::write(
        root.file("Cargo.toml"),
        "[package]\nname='probe'\nversion='1.0.0'\n[lib]\npath='lib.rs'\n",
    )
    .unwrap();
    let file = root.file("lib.rs");
    let source = "pub fn old() {}\n";
    std::fs::write(&file, source).unwrap();
    let mut session = edit_session(&root, &file);
    change_doc(&mut session, &file, 5, source);
    let slot = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/rename",
            &file,
            json!({"position":{"line":0,"character":7},"newName":"new"}),
        ),
    );
    let answer = Answer::Rename(
        Ok(RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: file.clone(),
                expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                byte_start: 7,
                byte_end: 10,
                new_text: "new".into(),
            }],
            refusal_reason: None,
        }),
        CompilerInputs::default(),
    );
    std::fs::create_dir(root.file("tests")).unwrap();
    std::fs::write(
        root.file("tests/use_probe.rs"),
        "fn main() { probe::old(); }\n",
    )
    .unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
    assert!(response.get("result").is_none());
}

#[test]
fn rename_rejects_a_new_target_created_through_a_symlinked_tests_dir_after_dispatch() {
    let root = TempRoot::new("rename-discovery-symlinked-tests");
    std::fs::create_dir(root.file("cases")).unwrap();
    std::os::unix::fs::symlink(root.file("cases"), root.file("tests")).unwrap();
    std::fs::write(
        root.file("Cargo.toml"),
        "[package]\nname='probe'\nversion='1.0.0'\n[lib]\npath='lib.rs'\n",
    )
    .unwrap();
    let file = root.file("lib.rs");
    let source = "pub fn old() {}\n";
    std::fs::write(&file, source).unwrap();
    let mut session = edit_session(&root, &file);
    change_doc(&mut session, &file, 5, source);
    let slot = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/rename",
            &file,
            json!({"position":{"line":0,"character":7},"newName":"new"}),
        ),
    );
    let answer = Answer::Rename(
        Ok(RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: file.clone(),
                expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                byte_start: 7,
                byte_end: 10,
                new_text: "new".into(),
            }],
            refusal_reason: None,
        }),
        CompilerInputs::default(),
    );
    std::fs::write(
        root.file("tests/use_probe.rs"),
        "fn main() { probe::old(); }\n",
    )
    .unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
    assert!(response.get("result").is_none());
}

#[test]
fn rename_after_dispatch_through_a_symlinked_tests_dir_respects_disabled_autotests() {
    for (created, rejected) in [("declared.rs", true), ("scratch.rs", false)] {
        let root = TempRoot::new("rename-discovery-disabled-autotests");
        std::fs::create_dir(root.file("cases")).unwrap();
        std::os::unix::fs::symlink(root.file("cases"), root.file("tests")).unwrap();
        std::fs::write(
            root.file("Cargo.toml"),
            "[package]\nname='probe'\nversion='1.0.0'\nedition='2021'\nautotests=false\n[lib]\npath='lib.rs'\n\n[[test]]\nname='declared'\n",
        )
        .unwrap();
        let file = root.file("lib.rs");
        let source = "pub fn old() {}\n";
        std::fs::write(&file, source).unwrap();
        let mut session = edit_session(&root, &file);
        change_doc(&mut session, &file, 5, source);
        let slot = query(
            &mut session,
            &request(
                &json!(2),
                "textDocument/rename",
                &file,
                json!({"position":{"line":0,"character":7},"newName":"new"}),
            ),
        );
        let answer = Answer::Rename(
            Ok(RenamePayload {
                edits: vec![WorkspaceTextEdit {
                    file: file.clone(),
                    expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                    byte_start: 7,
                    byte_end: 10,
                    new_text: "new".into(),
                }],
                refusal_reason: None,
            }),
            CompilerInputs::default(),
        );
        std::fs::write(
            root.file(&format!("tests/{created}")),
            "fn main() { probe::old(); }\n",
        )
        .unwrap();
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(2));
        if rejected {
            assert_eq!(
                response["error"]["code"].as_i64(),
                Some(-32_801),
                "{response}"
            );
            assert!(response.get("result").is_none());
        } else {
            assert!(response["error"].is_null(), "{response}");
            assert!(response["result"]["documentChanges"].as_array().is_some());
        }
    }
}

#[test]
fn rename_rejects_a_new_standalone_root_created_after_dispatch() {
    for name in ["child.rs", "helper.rs"] {
        let root = TempRoot::new("rename-standalone-root");
        let file = root.file(name);
        let source = "pub fn old() {}\n";
        std::fs::write(&file, source).unwrap();
        let mut session = edit_session(&root, &file);
        change_doc(&mut session, &file, 5, source);
        let request = request(
            &json!(2),
            "textDocument/rename",
            &file,
            json!({"position":{"line":0,"character":7},"newName":"new"}),
        );
        let slot = query(&mut session, &request);
        let answer = Answer::Rename(
            Ok(RenamePayload {
                edits: vec![WorkspaceTextEdit {
                    file: file.clone(),
                    expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                    byte_start: 7,
                    byte_end: 10,
                    new_text: "new".into(),
                }],
                refusal_reason: None,
            }),
            CompilerInputs::default(),
        );
        let stem = Path::new(name).file_stem().unwrap().to_str().unwrap();
        std::fs::write(
            root.file("lib.rs"),
            format!("mod {stem};\npub fn call() {{ {stem}::old(); }}\n"),
        )
        .unwrap();
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(2));
        assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
        assert!(response.get("result").is_none());

        let slot = query(&mut session, &request);
        let answer = Answer::Rename(
            Ok(RenamePayload {
                edits: vec![WorkspaceTextEdit {
                    file: file.clone(),
                    expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                    byte_start: 7,
                    byte_end: 10,
                    new_text: "new".into(),
                }],
                refusal_reason: None,
            }),
            CompilerInputs::default(),
        );
        std::fs::create_dir(root.file("unrelated")).unwrap();
        std::fs::write(root.file("unrelated/lib.rs"), "pub fn other() {}\n").unwrap();
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(2));
        assert!(response["error"].is_null(), "{response}");
        assert!(
            response["result"]["documentChanges"].as_array().is_some(),
            "{response}"
        );
    }
}

#[test]
fn rename_rejects_an_unwritten_caller_made_a_target_by_a_new_tests_symlink() {
    for linked in [false, true] {
        let root = TempRoot::new("rename-unwritten-caller-symlink");
        std::fs::create_dir(root.file("cases")).unwrap();
        std::fs::write(
            root.file("Cargo.toml"),
            "[package]\nname='probe'\nversion='1.0.0'\nedition='2021'\n[lib]\npath='lib.rs'\n",
        )
        .unwrap();
        let file = root.file("lib.rs");
        let source = "pub fn old() {}\n";
        std::fs::write(&file, source).unwrap();
        let mut session = edit_session(&root, &file);
        change_doc(&mut session, &file, 5, source);
        let caller = root.file("cases/caller.rs");
        open_doc(&mut session, &caller, 1, "fn call() { probe::old(); }\n");
        let slot = query(
            &mut session,
            &request(
                &json!(2),
                "textDocument/rename",
                &file,
                json!({"position":{"line":0,"character":7},"newName":"new"}),
            ),
        );
        let payload = RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: file.clone(),
                expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                byte_start: 7,
                byte_end: 10,
                new_text: "new".into(),
            }],
            refusal_reason: None,
        };
        let reply = OverlayInspection {
            request_id: slot.job.seq,
            document_generation: slot.job.document().unwrap().overlay.document_generation(),
            complete: true,
            diagnostics: Vec::new(),
            payload: payload.to_payload_bytes().unwrap(),
        };
        let answer = inspection(&slot.job, reply, None).unwrap();
        if linked {
            std::os::unix::fs::symlink(root.file("cases"), root.file("tests")).unwrap();
        }
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(2));
        if linked {
            assert_eq!(
                response["error"]["code"].as_i64(),
                Some(-32_801),
                "{response}"
            );
            assert!(response.get("result").is_none(), "{response}");
        } else {
            assert!(response["error"].is_null(), "{response}");
            assert!(
                response["result"]["documentChanges"].as_array().is_some(),
                "{response}"
            );
        }
    }
}

#[derive(Clone, Copy)]
enum AfterDispatchCaller {
    SavedUseProbe,
    BuildTarget,
    ExternalUse,
    FixtureDataDir,
    FixtureMainDir,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterDispatchOperation {
    References,
    Rename,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterDispatchStage {
    BeforeCapture,
    AfterResponse,
    ContentsAfterResponse,
}

fn introduce_after_dispatch_caller(
    root: &TempRoot,
    caller: AfterDispatchCaller,
    external: Option<&TempRoot>,
) {
    std::fs::create_dir(root.file("tests")).unwrap();
    match caller {
        AfterDispatchCaller::SavedUseProbe => {
            std::fs::write(
                root.file("tests/use_probe.rs"),
                "fn main() { probe::add(2, 3); }\n",
            )
            .unwrap();
        }
        AfterDispatchCaller::BuildTarget => {
            std::fs::write(
                root.file("tests/build.rs"),
                "fn main() { probe::add(2, 3); }\n",
            )
            .unwrap();
        }
        AfterDispatchCaller::ExternalUse => {
            std::os::unix::fs::symlink(
                external.unwrap().file("caller.rs"),
                root.file("tests/use.rs"),
            )
            .unwrap();
        }
        AfterDispatchCaller::FixtureDataDir | AfterDispatchCaller::FixtureMainDir => {
            std::os::unix::fs::symlink(external.unwrap().path(), root.file("tests/fixtures"))
                .unwrap();
        }
    }
}

fn query_without_response(session: &mut SessionSupervisor<Vec<u8>>, message: &Value) -> JobSlot {
    send_frame(session, message);
    assert_eq!(drain(session), Vec::<Value>::new());
    take_one(session)
}

fn after_dispatch_answer(
    session: &mut SessionSupervisor<Vec<u8>>,
    file: &str,
    operation: AfterDispatchOperation,
) -> (JobSlot, Answer) {
    let start = byte_of(SOURCE, "add");
    let call = byte_of(SOURCE, "add(2");
    let (slot, payload) = if operation == AfterDispatchOperation::Rename {
        let slot = query_without_response(
            session,
            &request(
                &json!(4),
                "textDocument/rename",
                file,
                json!({"position":position(SOURCE, start),"newName":"sum"}),
            ),
        );
        let payload = RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: file.to_owned(),
                expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                byte_start: start,
                byte_end: start + 3,
                new_text: "sum".into(),
            }],
            refusal_reason: None,
        }
        .to_payload_bytes()
        .unwrap();
        (slot, payload)
    } else {
        let slot = query_without_response(
            session,
            &request(
                &json!(4),
                "textDocument/references",
                file,
                json!({"position":position(SOURCE, call),"context":{"includeDeclaration":true}}),
            ),
        );
        let payload = LocationsPayload(vec![
            OverlaySpan {
                file: file.to_owned(),
                byte_start: start,
                byte_end: start + 3,
            },
            OverlaySpan {
                file: file.to_owned(),
                byte_start: call,
                byte_end: call + 3,
            },
        ])
        .to_payload_bytes()
        .unwrap();
        (slot, payload)
    };
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: Vec::new(),
        payload,
    };
    let answer = inspection(&slot.job, reply, None).unwrap();
    (slot, answer)
}

fn after_dispatch_discovery_response(
    name: &str,
    operation: AfterDispatchOperation,
    caller: Option<AfterDispatchCaller>,
) -> Value {
    after_dispatch_discovery_response_at(name, operation, caller, AfterDispatchStage::AfterResponse)
}

fn after_dispatch_discovery_response_at(
    name: &str,
    operation: AfterDispatchOperation,
    caller: Option<AfterDispatchCaller>,
    stage: AfterDispatchStage,
) -> Value {
    let external = match caller {
        Some(AfterDispatchCaller::ExternalUse) => {
            let dir = TempRoot::new(&format!("{name}-external"));
            std::fs::write(dir.file("caller.rs"), "fn main() { probe::add(2, 3); }\n").unwrap();
            Some(dir)
        }
        Some(AfterDispatchCaller::FixtureDataDir) => {
            let dir = TempRoot::new(&format!("{name}-external"));
            std::fs::write(dir.file("data.rs"), "fn main() { probe::add(2, 3); }\n").unwrap();
            Some(dir)
        }
        Some(AfterDispatchCaller::FixtureMainDir) => {
            let dir = TempRoot::new(&format!("{name}-external"));
            if stage != AfterDispatchStage::ContentsAfterResponse {
                std::fs::write(dir.file("main.rs"), "fn main() { probe::add(2, 3); }\n").unwrap();
            }
            Some(dir)
        }
        _ => None,
    };
    let (root, file, mut session) = if operation == AfterDispatchOperation::Rename {
        let root = TempRoot::new(name);
        let file = root.file("src/lib.rs");
        std::fs::create_dir_all(root.0.join("src")).unwrap();
        std::fs::write(&file, SOURCE).unwrap();
        let mut session = edit_session(&root, &file);
        change_doc(&mut session, &file, 5, SOURCE);
        (root, file, session)
    } else {
        fixture_session(name)
    };
    std::fs::write(
        root.file("Cargo.toml"),
        "[package]\nname='probe'\nversion='1.0.0'\nedition='2021'\n[lib]\npath='src/lib.rs'\n",
    )
    .unwrap();
    if stage != AfterDispatchStage::AfterResponse
        && let Some(caller) = caller
    {
        introduce_after_dispatch_caller(&root, caller, external.as_ref());
    }
    let (slot, answer) = after_dispatch_answer(&mut session, &file, operation);
    match stage {
        AfterDispatchStage::AfterResponse => {
            if let Some(caller) = caller {
                introduce_after_dispatch_caller(&root, caller, external.as_ref());
            }
        }
        AfterDispatchStage::ContentsAfterResponse => {
            std::fs::write(
                external.as_ref().unwrap().file("main.rs"),
                "fn main() { probe::add(2, 3); }\n",
            )
            .unwrap();
        }
        AfterDispatchStage::BeforeCapture => {}
    }
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    response_for(&drain(&mut session), &json!(4))
}

fn assert_after_dispatch_withheld(response: &Value) {
    assert_eq!(
        response["error"]["code"].as_i64(),
        Some(-32_801),
        "{response}"
    );
    assert!(response.get("result").is_none(), "{response}");
}

fn assert_after_dispatch_delivered(response: &Value, operation: AfterDispatchOperation) {
    assert!(response["error"].is_null(), "{response}");
    if operation == AfterDispatchOperation::Rename {
        assert!(
            response["result"]["documentChanges"].as_array().is_some(),
            "{response}"
        );
    } else {
        assert_eq!(
            response["result"].as_array().unwrap().len(),
            2,
            "{response}"
        );
    }
}

#[test]
fn references_and_rename_accept_a_data_only_symlinked_fixture_dir() {
    for (operation_name, operation) in [
        ("references", AfterDispatchOperation::References),
        ("rename", AfterDispatchOperation::Rename),
    ] {
        for (stage_name, stage) in [
            ("before-capture", AfterDispatchStage::BeforeCapture),
            ("after-response", AfterDispatchStage::AfterResponse),
        ] {
            let response = after_dispatch_discovery_response_at(
                &format!("fixture-data-{operation_name}-{stage_name}"),
                operation,
                Some(AfterDispatchCaller::FixtureDataDir),
                stage,
            );
            assert_after_dispatch_delivered(&response, operation);
        }
    }
}

#[test]
fn references_and_rename_reject_a_real_main_through_a_symlinked_fixture_dir() {
    for (operation_name, operation) in [
        ("references", AfterDispatchOperation::References),
        ("rename", AfterDispatchOperation::Rename),
    ] {
        for (stage_name, stage) in [
            ("existing", AfterDispatchStage::AfterResponse),
            ("through-alias", AfterDispatchStage::ContentsAfterResponse),
        ] {
            let response = after_dispatch_discovery_response_at(
                &format!("fixture-main-{operation_name}-{stage_name}"),
                operation,
                Some(AfterDispatchCaller::FixtureMainDir),
                stage,
            );
            assert_after_dispatch_withheld(&response);
        }
    }
}

#[test]
fn references_and_rename_reject_a_real_main_existing_under_a_fixture_link_at_capture() {
    for (operation_name, operation) in [
        ("references", AfterDispatchOperation::References),
        ("rename", AfterDispatchOperation::Rename),
    ] {
        let external = TempRoot::new(&format!("fixture-main-existing-{operation_name}-external"));
        std::fs::write(
            external.file("main.rs"),
            "fn main() { probe::add(2, 3); }\n",
        )
        .unwrap();
        let (root, file, mut session) = if operation == AfterDispatchOperation::Rename {
            let root = TempRoot::new(&format!("fixture-main-existing-{operation_name}"));
            let file = root.file("src/lib.rs");
            std::fs::create_dir_all(root.0.join("src")).unwrap();
            std::fs::write(&file, SOURCE).unwrap();
            let mut session = edit_session(&root, &file);
            change_doc(&mut session, &file, 5, SOURCE);
            (root, file, session)
        } else {
            fixture_session(&format!("fixture-main-existing-{operation_name}"))
        };
        std::fs::write(
            root.file("Cargo.toml"),
            "[package]\nname='probe'\nversion='1.0.0'\nedition='2021'\n[lib]\npath='src/lib.rs'\n",
        )
        .unwrap();
        std::fs::create_dir(root.file("tests")).unwrap();
        std::os::unix::fs::symlink(external.path(), root.file("tests/fixtures")).unwrap();
        let message = if operation == AfterDispatchOperation::Rename {
            request(
                &json!(4),
                "textDocument/rename",
                &file,
                json!({"position":position(SOURCE, byte_of(SOURCE, "add")),"newName":"sum"}),
            )
        } else {
            request(
                &json!(4),
                "textDocument/references",
                &file,
                json!({
                    "position":position(SOURCE, byte_of(SOURCE, "add(2")),
                    "context":{"includeDeclaration":true}
                }),
            )
        };
        send_frame(&mut session, &message);
        let responses = drain(&mut session);
        assert_eq!(responses.len(), 1, "{responses:?}");
        let response = &responses[0];
        assert_eq!(response["id"].as_i64(), Some(4), "{response}");
        assert_eq!(
            response["error"]["code"].as_i64(),
            Some(-32_803),
            "{response}"
        );
        assert!(response.get("result").is_none(), "{response}");
    }
}

#[test]
fn references_reject_a_saved_target_created_after_the_worker_result() {
    for created in [false, true] {
        let response = after_dispatch_discovery_response(
            "references-discovery",
            AfterDispatchOperation::References,
            created.then_some(AfterDispatchCaller::SavedUseProbe),
        );
        if created {
            assert_after_dispatch_withheld(&response);
        } else {
            assert_after_dispatch_delivered(&response, AfterDispatchOperation::References);
        }
    }
}

#[test]
fn references_reject_a_saved_build_target_created_after_the_worker_result() {
    for created in [false, true] {
        let response = after_dispatch_discovery_response(
            "references-discovery-build",
            AfterDispatchOperation::References,
            created.then_some(AfterDispatchCaller::BuildTarget),
        );
        if created {
            assert_after_dispatch_withheld(&response);
        } else {
            assert_after_dispatch_delivered(&response, AfterDispatchOperation::References);
        }
    }
}

#[test]
fn references_reject_an_enabled_test_symlinked_outside_the_root_after_the_worker_result() {
    for created in [false, true] {
        let response = after_dispatch_discovery_response(
            "references-discovery-external-use",
            AfterDispatchOperation::References,
            created.then_some(AfterDispatchCaller::ExternalUse),
        );
        if created {
            assert_after_dispatch_withheld(&response);
        } else {
            assert_after_dispatch_delivered(&response, AfterDispatchOperation::References);
        }
    }
}

#[test]
fn rename_rejects_a_new_build_target_created_after_dispatch() {
    for created in [false, true] {
        let response = after_dispatch_discovery_response(
            "rename-discovery-build",
            AfterDispatchOperation::Rename,
            created.then_some(AfterDispatchCaller::BuildTarget),
        );
        if created {
            assert_after_dispatch_withheld(&response);
        } else {
            assert_after_dispatch_delivered(&response, AfterDispatchOperation::Rename);
        }
    }
}

#[test]
fn rename_rejects_an_enabled_test_symlinked_outside_the_root_after_dispatch() {
    for created in [false, true] {
        let response = after_dispatch_discovery_response(
            "rename-discovery-external-use",
            AfterDispatchOperation::Rename,
            created.then_some(AfterDispatchCaller::ExternalUse),
        );
        if created {
            assert_after_dispatch_withheld(&response);
        } else {
            assert_after_dispatch_delivered(&response, AfterDispatchOperation::Rename);
        }
    }
}

#[test]
fn rename_after_dispatch_with_disabled_autotests_ignores_a_new_undeclared_test_file() {
    for (created, rejected) in [("declared.rs", true), ("scratch.rs", false)] {
        let root = TempRoot::new("rename-discovery-disabled-autotests-real");
        std::fs::create_dir(root.file("tests")).unwrap();
        std::fs::write(
            root.file("Cargo.toml"),
            "[package]\nname='probe'\nversion='1.0.0'\nedition='2021'\nautotests=false\n[lib]\npath='lib.rs'\n\n[[test]]\nname='declared'\n",
        )
        .unwrap();
        let file = root.file("lib.rs");
        let source = "pub fn old() {}\n";
        std::fs::write(&file, source).unwrap();
        let mut session = edit_session(&root, &file);
        change_doc(&mut session, &file, 5, source);
        let slot = query(
            &mut session,
            &request(
                &json!(2),
                "textDocument/rename",
                &file,
                json!({"position":{"line":0,"character":7},"newName":"new"}),
            ),
        );
        let payload = RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: file.clone(),
                expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
                byte_start: 7,
                byte_end: 10,
                new_text: "new".into(),
            }],
            refusal_reason: None,
        };
        let reply = OverlayInspection {
            request_id: slot.job.seq,
            document_generation: slot.job.document().unwrap().overlay.document_generation(),
            complete: true,
            diagnostics: Vec::new(),
            payload: payload.to_payload_bytes().unwrap(),
        };
        let answer = inspection(&slot.job, reply, None).unwrap();
        std::fs::write(
            root.file(&format!("tests/{created}")),
            "fn main() { probe::old(); }\n",
        )
        .unwrap();
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(2));
        if rejected {
            assert_eq!(
                response["error"]["code"].as_i64(),
                Some(-32_801),
                "{response}"
            );
            assert!(response.get("result").is_none(), "{response}");
        } else {
            assert!(response["error"].is_null(), "{response}");
            assert!(
                response["result"]["documentChanges"].as_array().is_some(),
                "{response}"
            );
        }
    }
}

#[test]
fn code_actions_reject_a_second_owner_created_after_the_worker_result() {
    for owned in [false, true] {
        let root = TempRoot::new("action-second-owner");
        std::fs::create_dir(root.file("src")).unwrap();
        std::fs::write(
            root.file("Cargo.toml"),
            "[package]\nname='probe'\nversion='1.0.0'\nedition='2021'\n[lib]\npath='src/lib.rs'\n",
        )
        .unwrap();
        std::fs::write(
            root.file("src/lib.rs"),
            "#[path=\"shared.rs\"]\npub mod shared;\n",
        )
        .unwrap();
        let file = root.file("src/shared.rs");
        let source = "pub fn old() {}\n";
        std::fs::write(&file, source).unwrap();
        let mut session = edit_session(&root, &file);
        change_doc(&mut session, &file, 5, source);
        let slot = query(
            &mut session,
            &request(
                &json!(2),
                "textDocument/codeAction",
                &file,
                json!({"range":expected_range(source, 0, 6),"context":{"diagnostics":[],"only":["quickfix"]}}),
            ),
        );
        let edit = WorkspaceTextEdit {
            file: file.clone(),
            expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
            byte_start: 3,
            byte_end: 3,
            new_text: "_".into(),
        };
        let answer = Answer::Actions(vec![("Prefix".into(), vec![edit])], compiler_read(&file));
        if owned {
            std::fs::write(
                root.file("src/main.rs"),
                "#[path=\"shared.rs\"]\nmod shared;\nfn main() {}\n",
            )
            .unwrap();
        }
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
            .unwrap();
        let response = response_for(&drain(&mut session), &json!(2));
        if owned {
            assert_eq!(
                response["error"]["code"].as_i64(),
                Some(-32_801),
                "{response}"
            );
            assert!(response.get("result").is_none(), "{response}");
        } else {
            assert!(response["error"].is_null(), "{response}");
            let document = &response["result"][0]["edit"]["documentChanges"][0];
            assert_eq!(document["textDocument"]["version"].as_i64(), Some(5));
            assert_eq!(document["edits"][0]["newText"].as_str(), Some("_"));
        }
    }
}

#[test]
fn overlay_read_survives_a_missing_leaf_but_not_retargeting() {
    let root = TempRoot::new("overlay-missing-leaf");
    let file = root.file("unsaved.rs");
    let alias = root.file("route.rs");
    let other = root.file("other.rs");
    std::fs::write(&file, "on disk").unwrap();
    std::os::unix::fs::symlink("unsaved.rs", &alias).unwrap();
    let inputs = overlay_content_inputs(&alias, "in editor", Path::new(&file));
    assert!(inputs.current());
    std::fs::remove_file(&file).unwrap();
    assert!(inputs.current());
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(other, &alias).unwrap();
    assert!(!inputs.current());
}

#[test]
fn rename_rechecks_the_destination_of_an_aliased_overlay_read() {
    let root = TempRoot::new("rename-alias-overlay");
    std::fs::create_dir(root.file("dirA")).unwrap();
    std::fs::create_dir(root.file("dirB")).unwrap();
    let first = root.file("dirA/first.rs");
    let second = root.file("dirB/first.rs");
    let text = "pub fn add() {}\n";
    std::fs::write(&first, text).unwrap();
    std::fs::write(&second, text).unwrap();
    let dirlink = root.file("dirlink");
    std::os::unix::fs::symlink(root.file("dirA"), &dirlink).unwrap();
    let alias = format!("{dirlink}/first.rs");
    let lib = root.file("lib.rs");
    let lib_source = "pub fn caller() { first::add(); }\n";
    std::fs::write(&lib, lib_source).unwrap();
    let mut session = edit_session(&root, &lib);
    change_doc(&mut session, &lib, 5, lib_source);
    open_doc(&mut session, &first, 1, text);
    let request = request(
        &json!(2),
        "textDocument/rename",
        &first,
        json!({"position":{"line":0,"character":7},"newName":"sum"}),
    );
    let slot = query(&mut session, &request);
    let first_hash = slot.job.document().unwrap().overlay.overlay_hash();
    let lib_hash = slot.job.snapshot.get(&lib).unwrap().overlay.overlay_hash();
    let answer = Answer::Rename(
        Ok(RenamePayload {
            edits: vec![
                WorkspaceTextEdit {
                    file: first.clone(),
                    expected_file_hash: Some(first_hash),
                    byte_start: 7,
                    byte_end: 10,
                    new_text: "sum".into(),
                },
                WorkspaceTextEdit {
                    file: lib.clone(),
                    expected_file_hash: Some(lib_hash),
                    byte_start: u32::try_from(lib_source.find("add()").unwrap()).unwrap(),
                    byte_end: u32::try_from(lib_source.find("add()").unwrap() + 3).unwrap(),
                    new_text: "sum".into(),
                },
            ],
            refusal_reason: None,
        }),
        overlay_content_inputs(&alias, text, Path::new(&first)),
    );
    std::fs::remove_file(&dirlink).unwrap();
    std::os::unix::fs::symlink(root.file("dirB"), &dirlink).unwrap();
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
    assert!(response.get("result").is_none());

    std::fs::remove_file(&dirlink).unwrap();
    std::os::unix::fs::symlink(root.file("dirA"), &dirlink).unwrap();
    let slot = query(&mut session, &request);
    let answer = Answer::Rename(
        Ok(RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: first.clone(),
                expected_file_hash: Some(first_hash),
                byte_start: 7,
                byte_end: 10,
                new_text: "sum".into(),
            }],
            refusal_reason: None,
        }),
        overlay_content_inputs(&alias, text, Path::new(&first)),
    );
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert!(response.get("result").is_some(), "{response}");
}

#[test]
fn code_actions_reject_compiler_reads_that_differ_from_open_buffers() {
    let root = TempRoot::new("actions-open-reads");
    let lib = root.file("lib.rs");
    let source = "fn f() { let mut v = helper::make(); v.touch(); }\n";
    std::fs::write(&lib, source).unwrap();
    let helper = root.file("helper.rs");
    let disk_helper =
        "pub struct V;\npub fn make() -> V { V }\nimpl V { pub fn touch(&self) {} }\n";
    let overlay_helper =
        "pub struct V;\npub fn make() -> V { V }\nimpl V { pub fn touch(&mut self) {} }\n";
    std::fs::write(&helper, overlay_helper).unwrap();
    let mut session = edit_session(&root, &lib);
    change_doc(&mut session, &lib, 5, source);
    open_doc(&mut session, &helper, 1, overlay_helper);
    let slot = query(
        &mut session,
        &request(
            &json!(2),
            "textDocument/codeAction",
            &lib,
            json!({"range":expected_range(source, 0, u32::try_from(source.len() - 1).unwrap()),"context":{"diagnostics":[],"only":["quickfix"]}}),
        ),
    );
    std::fs::write(&helper, disk_helper).unwrap();
    let start = u32::try_from(source.find("mut ").unwrap()).unwrap();
    let edit = WorkspaceTextEdit {
        file: lib.clone(),
        expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
        byte_start: start,
        byte_end: start + 4,
        new_text: String::new(),
    };
    let answer = Answer::Actions(
        vec![("Remove mut".into(), vec![edit])],
        compiler_read(&helper),
    );
    session
        .finished(slot.role, slot.generation, slot.job.seq, Ok(answer))
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(2));
    assert_eq!(response["error"]["code"].as_i64(), Some(-32_801));
    assert!(response.get("result").is_none());
}

#[test]
fn compiler_insertions_are_versioned_and_rejected_after_reopen() {
    let root = TempRoot::new("action-commit");
    let file = root.file("lib.rs");
    std::fs::write(&file, SOURCE).unwrap();
    let mut session = edit_session(&root, &file);
    let request = request(
        &json!(2),
        "textDocument/codeAction",
        &file,
        json!({"range":expected_range(SOURCE, 0, 6),"context":{"diagnostics":[],"only":["quickfix"]}}),
    );
    for reopen in [false, true] {
        let slot = query(&mut session, &request);
        let edit = WorkspaceTextEdit {
            file: file.clone(),
            expected_file_hash: Some(slot.job.document().unwrap().overlay.overlay_hash()),
            byte_start: 3,
            byte_end: 3,
            new_text: "_".into(),
        };
        if reopen {
            close_doc(&mut session, &file);
            open_doc(&mut session, &file, 4, SOURCE);
        }
        let actions = Answer::Actions(
            vec![("Prefix".into(), vec![edit])],
            CompilerInputs::default(),
        );
        session
            .finished(slot.role, slot.generation, slot.job.seq, Ok(actions))
            .unwrap();
        let messages = drain(&mut session);
        if reopen {
            assert_eq!(messages[0]["error"]["code"].as_i64(), Some(-32_801));
        } else {
            let doc = &messages[0]["result"][0]["edit"]["documentChanges"][0];
            assert_eq!(doc["textDocument"]["version"].as_i64(), Some(4));
            assert_eq!(doc["edits"][0]["range"], expected_range(SOURCE, 3, 3));
        }
    }
}

fn saved_workspace(name: &str, source: &str) -> (TempRoot, String) {
    let root = TempRoot::new(name);
    std::fs::write(
        root.file("Cargo.toml"),
        "[package]\nname = \"reports\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\npath = \"lib.rs\"\n",
    )
    .unwrap();
    let file = root.file("lib.rs");
    std::fs::write(&file, source).unwrap();
    (root, file)
}

#[test]
fn saved_pull_revalidates_closed_binary_inputs() {
    let source = "const DATA: &[u8; 2] = include_bytes!(\"data.bin\");\n";
    let (root, file) = saved_workspace("saved-binary", source);
    let data = root.file("data.bin");
    std::fs::write(&data, [0xff]).unwrap();
    let mut session = new_session();
    initialize(
        &mut session,
        &root,
        InitConfig {
            pull: true,
            trusted: true,
            check_on_save: true,
        },
    );
    open_doc(&mut session, &file, 1, source);
    send_frame(
        &mut session,
        &json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":uri(&file)}}}),
    );
    let check = take_one(&mut session);
    let items = json!([{"source":"rustc","code":"E0308","message":"mismatched types","severity":1,"range":expected_range(source, 23, 49)}]);
    session
        .finished(
            check.role,
            check.generation,
            check.job.seq,
            Ok(Answer::Json(items.clone())),
        )
        .unwrap();
    let first = pull_empty(&mut session, &file, (1, None), &data);
    assert_eq!(first["items"], items);
    let previous = first["resultId"].as_str().unwrap();
    let second = pull_empty(&mut session, &file, (2, Some(previous)), &data);
    assert_eq!(second["kind"].as_str(), Some("unchanged"));
    std::fs::write(&data, [0xff, 0x00]).unwrap();
    let fixed = pull_empty(&mut session, &file, (3, Some(previous)), &data);
    assert_eq!(fixed["kind"].as_str(), Some("full"));
    assert_eq!(fixed["items"], json!([]));
    assert_ne!(fixed["resultId"].as_str(), Some(previous));
}

#[test]
fn saved_errors_follow_diagnostic_mode_and_never_replace_unsaved_text() {
    for pull in [false, true] {
        let (root, file) = saved_workspace("saved-reports", SOURCE);
        let mut session = new_session();
        initialize(
            &mut session,
            &root,
            InitConfig {
                pull,
                trusted: true,
                check_on_save: true,
            },
        );
        open_doc(&mut session, &file, 1, SOURCE);
        if !pull {
            let slot = take_one(&mut session);
            finish_diagnostics(&mut session, &slot, &file, "overlay");
            let _ = drain(&mut session);
        }
        let save = json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":uri(&file)}}});
        let items = json!([{"source":"rustc","message":"type error","code":"E0308","severity":1,"range":expected_range(SOURCE, 3, 6)}]);
        send_frame(&mut session, &save);
        let check = take_one(&mut session);
        session
            .finished(
                check.role,
                check.generation,
                check.job.seq,
                Ok(Answer::Json(items.clone())),
            )
            .unwrap();
        if pull {
            assert_eq!(drain(&mut session), Vec::<Value>::new());
            let slot = query(
                &mut session,
                &request(&json!(2), "textDocument/diagnostic", &file, json!({})),
            );
            session
                .finished(
                    slot.role,
                    slot.generation,
                    slot.job.seq,
                    Ok(Answer::Json(json!([]))),
                )
                .unwrap();
            assert_eq!(drain(&mut session)[0]["result"]["items"], items);
        } else {
            let published = drain(&mut session);
            assert_eq!(published[0]["params"]["version"].as_i64(), Some(1));
            assert_eq!(published[0]["params"]["diagnostics"], items);
        }
        send_frame(&mut session, &save);
        let check = take_one(&mut session);
        std::fs::write(&file, SOURCE.replace("add", "sum")).unwrap();
        session
            .finished(
                check.role,
                check.generation,
                check.job.seq,
                Ok(Answer::Json(items.clone())),
            )
            .unwrap();
        assert_eq!(drain(&mut session), Vec::<Value>::new());
        std::fs::write(&file, SOURCE).unwrap();
        send_frame(&mut session, &save);
        let check = take_one(&mut session);
        change_doc(&mut session, &file, 2, "fn fixed() {}\n");
        session
            .finished(
                check.role,
                check.generation,
                check.job.seq,
                Ok(Answer::Json(items)),
            )
            .unwrap();
        assert_eq!(drain(&mut session), Vec::<Value>::new());
    }
}

struct SymlinkGuard(PathBuf);

impl Drop for SymlinkGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn rename_through_symlinked_root_is_contained_in_canonical_workspace() {
    let root = TempRoot::new("link-rename");
    let file = root.file("src/lib.rs");
    std::fs::create_dir_all(root.0.join("src")).unwrap();
    std::fs::write(&file, SOURCE).unwrap();
    let link_path = std::env::temp_dir().join(format!("crabinary-lsp-link-{}", std::process::id()));
    let _ = std::fs::remove_file(&link_path);
    std::os::unix::fs::symlink(&root.0, &link_path).unwrap();
    let _link_guard = SymlinkGuard(link_path.clone());
    let linked = link_path.join("src/lib.rs").to_str().unwrap().to_owned();
    let mut session = new_session();
    send_frame(
        &mut session,
        &json!({
            "jsonrpc":"2.0","id":"init","method":"initialize",
            "params":{
                "rootUri":uri(link_path.to_str().unwrap()),
                "capabilities":{"workspace":{"workspaceEdit":{"documentChanges":true}}}
            }
        }),
    );
    assert_eq!(drain(&mut session).len(), 1);
    open_doc(&mut session, &linked, 1, SOURCE);
    let diagnostic = take_one(&mut session);
    finish_diagnostics(&mut session, &diagnostic, &linked, "syntax");
    let _ = drain(&mut session);
    let slot = query(
        &mut session,
        &request(
            &json!(6),
            "textDocument/rename",
            &linked,
            json!({"position":position(SOURCE, byte_of(SOURCE, "add")),"newName":"sum"}),
        ),
    );
    let start = byte_of(SOURCE, "add");
    let hash = slot.job.document().unwrap().overlay.overlay_hash();
    let payload = RenamePayload {
        edits: vec![WorkspaceTextEdit {
            file: linked.clone(),
            expected_file_hash: Some(hash),
            byte_start: start,
            byte_end: start + 3,
            new_text: "sum".into(),
        }],
        refusal_reason: None,
    };
    let reply = OverlayInspection {
        request_id: slot.job.seq,
        document_generation: slot.job.document().unwrap().overlay.document_generation(),
        complete: true,
        diagnostics: Vec::new(),
        payload: payload.to_payload_bytes().unwrap(),
    };
    let result = inspection(&slot.job, reply, None);
    session
        .finished(slot.role, slot.generation, slot.job.seq, result)
        .unwrap();
    let response = response_for(&drain(&mut session), &json!(6));
    assert!(response["error"].is_null());
    assert!(response["result"]["documentChanges"].as_array().is_some());
}
