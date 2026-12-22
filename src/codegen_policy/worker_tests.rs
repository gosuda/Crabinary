use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::AdapterClient;
use crate::adapter::{
    ArtifactKind, CodegenPath, CompileUnitRequest, ConfigId, DepReadKind, DevPolicyVersion,
    DocumentSymbolsPayload, FallbackReason, InspectOverlayRequest, LocationsPayload, OverlayQuery,
    PassMask, SavedDisk, SnapshotHash, UnitId, locate_adapter_bin,
};
use crate::wire::{StrListView, WireWriter};

mod archive;
mod link_set;
mod renew;
mod staticlib;

struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("worker-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn list<'a>(items: &[&str], buf: &'a mut Vec<u8>) -> StrListView<'a> {
    let mut writer = WireWriter::clear(buf);
    for item in items {
        writer.write_str(item).unwrap();
    }
    StrListView::from_raw(u32::try_from(items.len()).unwrap(), buf).unwrap()
}

pub(super) fn adapter_binary() -> &'static Path {
    static BIN: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        if std::env::var_os("CRABINARY_ADAPTER_BIN").is_some() {
            return locate_adapter_bin().unwrap();
        }
        let output = Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../adapters/rustc-1-100/test_binary.py"
            ))
            .arg(env!("CARGO"))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success(), "adapter build: {}", output.status);
        PathBuf::from(OsString::from_vec(output.stdout))
    });
    &BIN
}

fn worker(role: &str) -> AdapterClient {
    AdapterClient::spawn_with_args(adapter_binary(), &["--worker", role]).unwrap()
}

fn overlay<'a>(
    ws: &'a Workspace,
    text: &'a str,
    query: OverlayQuery<'a>,
) -> InspectOverlayRequest<'a> {
    InspectOverlayRequest {
        session_id: 8,
        request_id: 9,
        document_generation: 4,
        base: SavedDisk(SnapshotHash::hash_bytes(b"base")),
        overlay_hash: SnapshotHash::hash_bytes(text.as_bytes()),
        document_path: "lib.rs",
        document_version: 3,
        document_text: text,
        workspace_root: ws.path(),
        trusted: false,
        rustc_args: StrListView::EMPTY,
        query,
    }
}

#[test]
fn syntax_rejects_forged_stale_and_closed_document_versions_without_replacing_text() {
    let mut worker = worker("syntax");
    let ws = Workspace::new("syntax");
    let req = overlay(&ws, "pub struct Live;", OverlayQuery::DocumentSymbols);
    let first = worker.inspect_overlay(&req).unwrap();
    assert_eq!(
        DocumentSymbolsPayload::from_payload_bytes(&first.payload)
            .unwrap()
            .0[0]
            .name,
        "Live"
    );
    let other = overlay(&ws, "struct Stale;", OverlayQuery::DocumentSymbols);
    for bad in [
        InspectOverlayRequest {
            overlay_hash: req.overlay_hash,
            document_version: 4,
            ..other
        },
        InspectOverlayRequest {
            document_version: 2,
            ..other
        },
        InspectOverlayRequest {
            document_generation: 3,
            document_version: 99,
            ..other
        },
        other,
    ] {
        assert!(worker.inspect_overlay(&bad).is_err());
    }
    assert_eq!(worker.inspect_overlay(&req).unwrap(), first);
    worker.close_overlay(8, "lib.rs").unwrap();
    assert!(worker.inspect_overlay(&req).is_err());
    let reopened = InspectOverlayRequest {
        document_generation: 5,
        document_version: 1,
        ..other
    };
    let result = worker.inspect_overlay(&reopened).unwrap();
    assert_eq!(
        DocumentSymbolsPayload::from_payload_bytes(&result.payload)
            .unwrap()
            .0[0]
            .name,
        "Stale"
    );
    let incomplete = overlay(&ws, "fn incomplete( {", OverlayQuery::SyntaxDiagnostics);
    let answer = worker
        .inspect_overlay(&InspectOverlayRequest {
            session_id: 10,
            ..incomplete
        })
        .unwrap();
    assert!(!answer.complete && answer.diagnostics.iter().any(|d| d.severity == 1));
    worker.shutdown().unwrap();
}

#[test]
fn syntax_diagnostics_locate_the_virtual_document_at_the_original_crlf_eof() {
    let ws = Workspace::new("syntax-eof");
    let mut syntax = worker("syntax");
    let text = "pub fn broken() {\r\n";
    let reply = syntax
        .inspect_overlay(&overlay(&ws, text, OverlayQuery::SyntaxDiagnostics))
        .unwrap();
    let end = u32::try_from(text.len()).unwrap();
    assert!(
        !reply.complete
            && reply.diagnostics.iter().any(|d| {
                d.severity == 1
                    && Path::new(&d.file) == ws.0.join("lib.rs")
                    && (d.byte_start, d.byte_end) == (end, end)
            }),
        "{:?}",
        reply.diagnostics
    );
    syntax.shutdown().unwrap();
}

#[test]
fn semantic_worker_limits_arguments_and_serves_only_current_in_memory_text() {
    let mut worker = worker("semantic");
    let ws = Workspace::new("semantic");
    let text = "pub fn live() {}\r\npub fn other() { live(); }";
    let req = overlay(
        &ws,
        text,
        OverlayQuery::Definition {
            byte_offset: u32::try_from(text.rfind("live").unwrap()).unwrap(),
        },
    );
    for flag in [
        "--emit=link",
        "-Clinker=/bin/false",
        "--extern=dummy=/absent.rlib",
        "-Ldependency=.",
        "--print=sysroot",
    ] {
        let mut args = Vec::new();
        assert!(
            worker
                .inspect_overlay(&InspectOverlayRequest {
                    rustc_args: list(&[flag], &mut args),
                    ..req
                })
                .is_err(),
            "{flag}"
        );
    }
    let first = worker.inspect_overlay(&req).unwrap();
    assert!(first.complete, "{:?}", first.diagnostics);
    let links = LocationsPayload::from_payload_bytes(&first.payload).unwrap();
    assert_eq!(links.0.len(), 1);
    assert_eq!((links.0[0].byte_start, links.0[0].byte_end), (7, 11));
    let incomplete = overlay(
        &ws,
        "fn broken() { let x: u8 = true; }",
        OverlayQuery::SemanticDiagnostics,
    );
    let answer = worker
        .inspect_overlay(&InspectOverlayRequest {
            document_version: 4,
            ..incomplete
        })
        .unwrap();
    assert!(
        !answer.complete
            && answer
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0308"))
    );
    assert!(fs::read_dir(&ws.0).unwrap().next().is_none());
    assert!(worker.probe_cargo_layout(ws.path(), None, false).is_err());
    worker.shutdown().unwrap();
}

fn linked_module_overlay(req: &InspectOverlayRequest<'_>) -> crate::adapter::UnsavedOverlay {
    let root = Path::new(req.workspace_root);
    fs::create_dir(root.join("inside")).unwrap();
    let target = root.join("inside/mod.rs");
    fs::write(&target, "pub fn old() {}").unwrap();
    std::os::unix::fs::symlink("inside", root.join("helper")).unwrap();
    crate::adapter::UnsavedOverlay::new(
        req.base,
        req.session_id,
        req.document_generation + 1,
        target,
        2,
        "#[inline]\npub fn live() {}".to_owned(),
    )
}

const LINKED_CALL: &str = "mod helper; pub fn run() { helper::live(); }";

fn assert_live_definition(
    client: &mut AdapterClient,
    req: &InspectOverlayRequest<'_>,
    target: &Path,
) {
    let reply = client.inspect_overlay(req).unwrap();
    assert!(reply.complete, "request {}: {reply:?}", req.request_id);
    let locations = LocationsPayload::from_payload_bytes(&reply.payload).unwrap();
    assert_eq!(locations.0.len(), 1, "{locations:?}");
    let span = &locations.0[0];
    assert_eq!(Path::new(&span.file), target);
    assert_eq!((span.byte_start, span.byte_end), (17, 21));
}

#[test]
fn linked_module_definition_uses_the_open_target_path_and_bytes_on_repeat() {
    let ws = Workspace::new("linked-open-definition");
    let req = overlay(
        &ws,
        LINKED_CALL,
        OverlayQuery::Definition {
            byte_offset: u32::try_from(LINKED_CALL.find("live").unwrap()).unwrap(),
        },
    );
    let opened = linked_module_overlay(&req);
    let mut client = worker("semantic");
    client.sync_overlay(&opened).unwrap();
    for request_id in [10, 11] {
        assert_live_definition(
            &mut client,
            &InspectOverlayRequest { request_id, ..req },
            opened.path(),
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn linked_module_symbols_follow_close_and_reopen_with_an_unchanged_root() {
    use crate::adapter::{UnsavedOverlay, WorkspaceSymbolsPayload};

    let ws = Workspace::new("linked-open-symbols");
    let req = overlay(&ws, "mod helper;", OverlayQuery::SemanticDiagnostics);
    let opened = linked_module_overlay(&req);
    let mut client = worker("semantic");
    let check = |client: &mut AdapterClient, first_id: u64, expected: &str, bounds: (u32, u32)| {
        for (delta, query) in [(0, "old"), (1, "live"), (2, "renewed")] {
            let reply = client
                .inspect_overlay(&InspectOverlayRequest {
                    request_id: first_id + delta,
                    query: OverlayQuery::WorkspaceSymbols { query },
                    ..req
                })
                .unwrap();
            assert!(reply.complete, "request {first_id}, {query}: {reply:?}");
            let symbols = WorkspaceSymbolsPayload::from_payload_bytes(&reply.payload).unwrap();
            if query != expected {
                assert!(
                    symbols.0.is_empty(),
                    "expected only {expected}: {symbols:?}"
                );
                continue;
            }
            assert_eq!(symbols.0.len(), 1, "expected {expected}: {symbols:?}");
            let symbol = &symbols.0[0];
            assert_eq!(symbol.name, expected);
            let span = &symbol.span;
            if expected == "old" {
                assert_eq!(
                    fs::canonicalize(&span.file).unwrap(),
                    opened.path().canonicalize().unwrap()
                );
            } else {
                assert_eq!(Path::new(&span.file), opened.path());
            }
            assert_eq!((span.byte_start, span.byte_end), bounds, "{symbol:?}");
        }
    };
    client.sync_overlay(&opened).unwrap();
    check(&mut client, 10, "live", (17, 21));
    check(&mut client, 13, "live", (17, 21));
    client
        .close_overlay(req.session_id, opened.path().to_str().unwrap())
        .unwrap();
    check(&mut client, 16, "old", (7, 10));
    client
        .sync_overlay(&UnsavedOverlay::new(
            req.base,
            req.session_id,
            opened.document_generation() + 1,
            opened.path().to_owned(),
            1,
            "pub fn renewed() {}".to_owned(),
        ))
        .unwrap();
    check(&mut client, 19, "renewed", (7, 14));
    client.shutdown().unwrap();
}

#[test]
fn linked_module_conflicting_open_aliases_block_definition_and_rename_until_close() {
    use crate::adapter::{RenamePayload, UnsavedOverlay};

    let ws = Workspace::new("linked-open-conflict");
    let byte_offset = u32::try_from(LINKED_CALL.find("live").unwrap()).unwrap();
    let req = overlay(&ws, LINKED_CALL, OverlayQuery::Definition { byte_offset });
    let opened = linked_module_overlay(&req);
    let alias = UnsavedOverlay::new(
        req.base,
        req.session_id,
        opened.document_generation() + 1,
        ws.0.join("helper/mod.rs"),
        1,
        "pub fn live() {}".to_owned(),
    );
    let mut client = worker("semantic");
    client.sync_overlay(&opened).unwrap();
    client.sync_overlay(&alias).unwrap();
    let definition = client.inspect_overlay(&req).unwrap();
    assert!(!definition.complete, "{definition:?}");
    if !definition.payload.is_empty() {
        let locations = LocationsPayload::from_payload_bytes(&definition.payload).unwrap();
        assert!(locations.0.is_empty(), "{locations:?}");
    }
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            request_id: 10,
            query: OverlayQuery::Rename {
                byte_offset,
                new_name: "replacement",
            },
            ..req
        })
        .unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        rename.refusal_reason.is_some() && rename.edits.is_empty(),
        "{rename:?}"
    );

    client
        .close_overlay(req.session_id, alias.path().to_str().unwrap())
        .unwrap();
    assert_live_definition(
        &mut client,
        &InspectOverlayRequest {
            request_id: 11,
            ..req
        },
        opened.path(),
    );
    client.shutdown().unwrap();
}

#[test]
fn path_attribute_through_escaped_symlink_uses_open_unsaved_helper() {
    use crate::adapter::UnsavedOverlay;

    let ws = Workspace::new("routed-symlink-unsaved-helper");
    fs::create_dir(ws.0.join("src")).unwrap();
    fs::create_dir_all(ws.0.join("deep/a/b")).unwrap();
    std::os::unix::fs::symlink("../deep/a/b", ws.0.join("src/link")).unwrap();
    fs::write(ws.0.join("src/lib.rs"), "pub fn stale() {}").unwrap();
    fs::write(ws.0.join("helper.rs"), "pub fn old() {}").unwrap();
    let text = "#[path = \"link/../../../helper.rs\"] mod helper; pub fn run() { helper::live(); }";
    let byte_offset = u32::try_from(text.rfind("live").unwrap()).unwrap();
    let req = overlay(&ws, text, OverlayQuery::Definition { byte_offset });
    let opened = UnsavedOverlay::new(
        req.base,
        req.session_id,
        req.document_generation + 1,
        ws.0.join("helper.rs"),
        2,
        "pub fn live() {}".to_owned(),
    );
    let mut client = worker("semantic");
    client.sync_overlay(&opened).unwrap();
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            document_path: "src/lib.rs",
            ..req
        })
        .unwrap();
    assert!(reply.complete, "{reply:?}");
    let locations = LocationsPayload::from_payload_bytes(&reply.payload).unwrap();
    assert_eq!(locations.0.len(), 1, "{locations:?}");
    let span = &locations.0[0];
    assert_eq!(
        fs::canonicalize(&span.file).unwrap(),
        fs::canonicalize(ws.0.join("helper.rs")).unwrap()
    );
    assert_eq!((span.byte_start, span.byte_end), (7, 11));
    client.shutdown().unwrap();
}

#[test]
fn path_attribute_through_escaped_symlink_outside_workspace_is_not_served_from_overlay() {
    use crate::adapter::UnsavedOverlay;

    let ws = Workspace::new("escaped-symlink-outside-workspace");
    let outside = Workspace::new("escaped-symlink-outside-target");
    std::os::unix::fs::symlink(&outside.0, ws.0.join("escape")).unwrap();
    fs::write(outside.0.join("helper.rs"), "pub fn old() {}").unwrap();
    fs::write(ws.0.join("lib.rs"), "pub fn stale() {}").unwrap();
    let text = "#[path = \"escape/helper.rs\"] mod helper; pub fn run() { helper::live(); }";
    let byte_offset = u32::try_from(text.rfind("live").unwrap()).unwrap();
    let req = overlay(&ws, text, OverlayQuery::Definition { byte_offset });
    let opened = UnsavedOverlay::new(
        req.base,
        req.session_id,
        req.document_generation + 1,
        ws.0.join("escape/helper.rs"),
        2,
        "pub fn live() {}".to_owned(),
    );
    let mut client = worker("semantic");
    client.sync_overlay(&opened).unwrap();
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            document_path: "lib.rs",
            ..req
        })
        .unwrap();
    assert!(!reply.complete, "{reply:?}");
    let outside_root = fs::canonicalize(&outside.0).unwrap();
    if !reply.payload.is_empty() {
        let locations = LocationsPayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            locations.0.iter().all(|span| {
                fs::canonicalize(&span.file).is_ok_and(|file| !file.starts_with(&outside_root))
                    && !span.file.ends_with("escape/helper.rs")
            }),
            "{locations:?}"
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn damaged_frame_exits_nonzero_instead_of_claiming_success() {
    let mut child = Command::new(adapter_binary())
        .arg("--ipc")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&[1, 0]).unwrap();
    assert!(!child.wait_with_output().unwrap().status.success());
}

fn compile<'a>(ws: &'a Workspace, src: &'a Path, args: StrListView<'a>) -> CompileUnitRequest<'a> {
    CompileUnitRequest {
        unit_id: UnitId(SnapshotHash::hash_bytes(b"probe")),
        config_id: ConfigId(SnapshotHash::hash_bytes(b"dev")),
        snapshot: SavedDisk(SnapshotHash::hash_bytes(b"disk")),
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            passes: PassMask::ALL,
        },
        crate_name: "probe",
        crate_root: src.to_str().unwrap(),
        out_dir: ws.path(),
        emit_kind: "link",
        sysroot: None,
        rustc_args: args,
        env_pairs: StrListView::EMPTY,
        extern_rlibs: StrListView::EMPTY,
        repack_svh: None,
        dev_queries: None,
        check_only: false,
    }
}

#[test]
fn direct_compilation_receives_the_callers_group_interrupts() {
    use rustix::process::{Pid, getpgid, getpgrp};

    let ws = Workspace::new("direct-group");
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() {}").unwrap();
    let request = CompileUnitRequest {
        emit_kind: "metadata",
        check_only: true,
        ..compile(&ws, &src, StrListView::EMPTY)
    };
    let bin = adapter_binary();
    let (result, _) = AdapterClient::compile_cancellable(
        bin,
        Command::new(bin).arg("--ipc"),
        &request,
        None,
        |child| {
            assert_eq!(getpgid(Some(Pid::from_child(child))).unwrap(), getpgrp());
            Ok(std::time::Duration::ZERO)
        },
    )
    .unwrap();
    assert!(result.success, "{}", result.stderr);
}

#[test]
fn cancelling_expansion_reaps_only_the_blocked_compiler_and_stops_its_child() {
    use std::io::Read;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let ws = Workspace::new("cancel-expansion");
    let gate = ws.0.join("gate");
    let listener = UnixListener::bind(&gate).unwrap();
    listener.set_nonblocking(true).unwrap();
    let source = ws.0.join("block.rs");
    let library = ws.0.join("libblock.so");
    fs::write(
        &source,
        r#"
extern crate proc_macro;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

#[proc_macro]
pub fn enter(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let mut socket = UnixStream::connect(std::env::var_os("EXPANSION_GATE").unwrap()).unwrap();
    let mut child = Command::new("/bin/cat")
        .stdin(OwnedFd::from(socket.try_clone().unwrap()))
        .stdout(Stdio::null())
        .spawn().unwrap();
    socket.write_all(&std::process::id().to_le_bytes()).unwrap();
    child.wait().unwrap();
    input
}
"#,
    )
    .unwrap();
    let built = Command::new("rustc")
        .args(["--edition=2024", "--crate-type=proc-macro"])
        .arg(&source)
        .arg("-o")
        .arg(&library)
        .status()
        .unwrap();
    assert!(built.success());
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() { block::enter!(); }").unwrap();
    let mut args = Vec::new();
    let mut externs = Vec::new();
    let req = CompileUnitRequest {
        emit_kind: "metadata",
        check_only: true,
        extern_rlibs: list(&["block", library.to_str().unwrap()], &mut externs),
        ..compile(&ws, &src, list(&["--edition=2024"], &mut args))
    };
    let bin = adapter_binary();
    let mut sibling = AdapterClient::spawn_binary(bin).unwrap();
    assert_eq!(sibling.ping(7).unwrap(), 7);
    let cancelled = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let job = scope.spawn(|| {
            AdapterClient::compile_cancellable(
                bin,
                Command::new(bin).arg("--ipc").env("EXPANSION_GATE", &gate),
                &req,
                Some(&cancelled),
                |_| Ok(Duration::ZERO),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if job.is_finished() || Instant::now() >= deadline {
                        cancelled.store(true, Ordering::Release);
                        return Err(std::io::Error::other("compiler did not enter the macro"));
                    }
                    std::thread::park_timeout(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut pid = [0; 4];
        stream.read_exact(&mut pid)?;
        let process = PathBuf::from(format!("/proc/{}", u32::from_le_bytes(pid)));
        assert!(process.exists());
        cancelled.store(true, Ordering::Release);
        assert_eq!(stream.read(&mut [0])?, 0);
        assert!(matches!(
            job.join().unwrap(),
            Err(crate::error::CrabinaryError::Cancelled)
        ));
        assert!(!process.exists());
        Ok(())
    })
    .unwrap();
    assert_eq!(sibling.ping(8).unwrap(), 8);
    sibling.shutdown().unwrap();
}

fn assert_rustc_diagnostics(name: &str, format: &str) {
    let ws = Workspace::new(name);
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() {\n    let _: i32 = false;\n}\n").unwrap();
    let flags = ["--edition=2024", format];
    let reference = Command::new("rustc")
        .current_dir(&ws.0)
        .arg(&src)
        .args(["--crate-name=probe", "--emit=metadata"])
        .args(flags)
        .output()
        .unwrap();
    let expected = String::from_utf8(reference.stderr).unwrap();
    assert!(!reference.status.success() && expected.contains("E0308"));
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        emit_kind: "metadata",
        check_only: true,
        ..compile(&ws, &src, list(&flags, &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let result = client.compile_unit(&request).unwrap();
    assert!(!result.success && result.artifacts.is_empty());
    assert_eq!(result.stderr, expected);
    client.shutdown().unwrap();
}

#[test]
fn compiler_diagnostics_preserve_rustc_source_labels_and_locations() {
    assert_rustc_diagnostics("human-errors", "--error-format=human");
}

#[test]
fn compiler_diagnostics_preserve_rustc_json_records() {
    assert_rustc_diagnostics("json-errors", "--error-format=json");
}

fn rustc_reference(request: &CompileUnitRequest<'_>, out: &Workspace) -> std::process::Output {
    Command::new("rustc")
        .arg(request.crate_root)
        .args([
            "--crate-name",
            request.crate_name,
            "--out-dir",
            out.path(),
            "--emit",
            request.emit_kind,
        ])
        .args(request.rustc_args.iter())
        .output()
        .unwrap()
}

#[test]
fn color_spelling_preserves_the_route_and_rustc_diagnostics_before_and_after_parsing() {
    let ws = Workspace::new("color-spelling");
    let reference = Workspace::new("color-reference");
    let src = ws.0.join("main.rs");
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let request = CompileUnitRequest {
        emit_kind: "metadata",
        check_only: true,
        ..compile(&ws, &src, StrListView::EMPTY)
    };
    let mut args = Vec::new();
    for (color, source, success) in [
        ("invalid", "fn main() {}", false),
        ("always", "fn main() { let _: i32 = false; }", false),
        ("never", "fn main() {}", true),
    ] {
        fs::write(&src, source).unwrap();
        let mut compile_color = |flags: &[&str]| {
            let req = CompileUnitRequest {
                rustc_args: list(flags, &mut args),
                ..request
            };
            let expected = rustc_reference(&req, &reference);
            assert_eq!(expected.status.success(), success, "{flags:?}");
            let result = client.compile_unit(&req).unwrap();
            assert_eq!(result.success, success, "{flags:?}");
            assert_eq!(Some(result.exit_code), expected.status.code());
            assert_eq!(result.stderr.as_bytes(), expected.stderr, "{flags:?}");
            if success {
                assert_eq!(result.artifacts.len(), 1);
                assert_eq!(result.artifacts[0].kind, ArtifactKind::Rmeta);
            } else {
                assert!(!result.stderr.is_empty() && result.artifacts.is_empty());
            }
            result.codegen_path
        };
        assert_eq!(
            compile_color(&[&format!("--color={color}")]),
            compile_color(&["--color", color])
        );
    }
    for flags in [&["--color"][..], &["--color", "never", "another.rs"]] {
        let rejected = client.compile_unit(&CompileUnitRequest {
            rustc_args: list(flags, &mut args),
            ..request
        });
        assert!(matches!(
            rejected,
            Err(crate::error::CrabinaryError::AdapterFailed { .. })
        ));
    }
    client.shutdown().unwrap();
}

#[test]
fn extra_filename_uses_rustc_output_names_for_every_spelling_and_the_last_override() {
    let ws = Workspace::new("extra-filename");
    let src = ws.0.join("main.rs");
    fs::write(&src, "pub fn main() {}").unwrap();
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let base = compile(&ws, &src, StrListView::EMPTY);
    let mut args = Vec::new();
    for (flags, emit_kind, codegen_path, kind) in [
        (
            &["--crate-type=rlib", "-Cextra-filename=_v2"][..],
            "metadata",
            base.codegen_path,
            ArtifactKind::Rmeta,
        ),
        (
            &["--crate-type=rlib", "-C", "extra-filename=Build7"],
            "link,metadata,dep-info,obj",
            base.codegen_path,
            ArtifactKind::Rlib,
        ),
        (
            &[
                "--crate-type=bin",
                "--codegen",
                "extra-filename=+bin.v2.release",
            ],
            "link,dep-info",
            CodegenPath::Reference(FallbackReason::PolicyDisabled),
            ArtifactKind::Executable,
        ),
        (
            &[
                "--crate-type=rlib",
                "-Cextra-filename=_old",
                "--codegen=extra-filename=_new.v2",
            ],
            "link,metadata,dep-info",
            base.codegen_path,
            ArtifactKind::Rlib,
        ),
    ] {
        let reference = Workspace::new("extra-reference");
        let req = CompileUnitRequest {
            rustc_args: list(flags, &mut args),
            emit_kind,
            check_only: emit_kind == "metadata",
            codegen_path,
            ..base
        };
        let expected = rustc_reference(&req, &reference);
        assert!(
            expected.status.success(),
            "{flags:?}: {}",
            String::from_utf8_lossy(&expected.stderr)
        );
        let result = client.compile_unit(&req).unwrap();
        assert!(result.success, "{flags:?}: {}", result.stderr);
        assert_eq!(result.stderr.as_bytes(), expected.stderr, "{flags:?}");
        assert_eq!(result.codegen_path, codegen_path);
        assert!(
            result
                .artifacts
                .iter()
                .any(|a| a.kind == kind && a.mandatory)
        );
        let mut paths: Vec<_> = fs::read_dir(&reference.0)
            .unwrap()
            .map(|entry| ws.0.join(entry.unwrap().file_name()))
            .collect();
        paths.sort_unstable();
        let returned: Vec<_> = result
            .artifacts
            .iter()
            .map(|a| Path::new(&a.path))
            .collect();
        assert_eq!(returned, paths, "{flags:?}");
    }
    client.shutdown().unwrap();
}

#[test]
fn extra_filename_repack_tracks_its_own_split_debug_files_and_excludes_neighbors() {
    use std::os::unix::fs::PermissionsExt;

    let ws = Workspace::new("extra-prior");
    let fresh = Workspace::new("extra-rebuilt");
    let src = ws.0.join("lib.rs");
    fs::write(&src, "pub fn compute(x: u32) -> u32 { x.wrapping_add(1) }").unwrap();
    let mut args = Vec::new();
    let flags = [
        "--crate-type=rlib",
        "-Cextra-filename=_v2",
        "-Cdebuginfo=2",
        "-Csplit-debuginfo=unpacked",
    ];
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let req = CompileUnitRequest {
        emit_kind: "link,metadata",
        ..compile(&ws, &src, list(&flags, &mut args))
    };
    let prior = client.compile_unit(&req).unwrap();
    assert!(prior.success, "{}", prior.stderr);
    let dwo = prior
        .artifacts
        .iter()
        .find(|a| a.kind == ArtifactKind::Dwo && a.mandatory)
        .unwrap();
    for neighbor in [
        "libprobe.rlib",
        "libprobe_v2_neighbor.rlib",
        "libprobe_v2-other.rmeta",
        "libprobe_v2.other.rlib",
        "probe_v2_more.rcgu.dwo",
    ] {
        fs::write(ws.0.join(neighbor), b"unrelated").unwrap();
    }
    let rebuild = CompileUnitRequest {
        out_dir: fresh.path(),
        repack_svh: Some(prior.repack_evidence(req.config_id, ws.path()).unwrap()),
        ..req
    };
    let mut expect_repack = |neighbor: &str| {
        let same = client.compile_unit(&rebuild).unwrap();
        assert!(
            same.success && same.svh_repacked,
            "{neighbor}: {}",
            same.stderr
        );
    };
    expect_repack("neighboring crate names");
    for (neighbor, mode) in [
        ("probe_v2.notes.rcgu.txt", 0o644),
        ("probe_v2", 0o755),
        ("probe_v2.o", 0o644),
    ] {
        let path = ws.0.join(neighbor);
        fs::write(&path, b"unrelated").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        expect_repack(neighbor);
        fs::remove_file(path).unwrap();
    }
    let other_dwo = "probe_v2.probe.0123456789abcdef-cgu.0.rcgu.dwo";
    let mut bytes = fs::read(&dwo.path).unwrap();
    fs::write(ws.0.join(other_dwo), &bytes).unwrap();
    expect_repack(other_dwo);
    fs::remove_file(&dwo.path).unwrap();
    let missing = client.compile_unit(&rebuild).unwrap();
    assert!(
        missing.success && !missing.svh_repacked,
        "{}",
        missing.stderr
    );
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&dwo.path, bytes).unwrap();
    let changed = client.compile_unit(&rebuild).unwrap();
    assert!(
        changed.success && !changed.svh_repacked,
        "{}",
        changed.stderr
    );
    client.shutdown().unwrap();
}

fn reject_damaged_rlib(name: &str, action: &str, witness: impl FnOnce(&Path, &[u8])) {
    reject_damaged_archive(name, "rlib", action, witness);
}

fn assert_archive_error(reply: &crate::adapter::AdapterResponse, ty: &str, archive: &Path) {
    use crate::adapter::AdapterResponse;
    let expected = format!("invalid {ty} output {}", archive.display());
    assert!(
        matches!(reply, AdapterResponse::Error { code: 1, message } if message.contains(&expected)),
        "expected {expected}: {reply:?}"
    );
}

fn archive_linker(ws: &Workspace, filename: &str, action: &str) -> String {
    use std::os::unix::fs::PermissionsExt;

    let linker = ws.0.join("cc");
    fs::write(
        &linker,
        format!(
            r#"#!/bin/sh
set -eu
/usr/bin/cc "$@"
cd "${{0%/*}}"
if [ -d control ]; then
    test -s out/{filename}
    {action}
fi
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o700)).unwrap();
    format!("-Clinker={}", linker.display())
}

fn reject_damaged_archive(
    name: &str,
    archive_type: &str,
    action: &str,
    witness: impl FnOnce(&Path, &[u8]),
) {
    use crate::adapter::AdapterRequest;

    let (filename, archive_kind, ty) = match archive_type {
        "rlib" => ("libprobe.rlib", ArtifactKind::Rlib, "Rlib"),
        "staticlib" => ("libprobe.a", ArtifactKind::Other, "StaticLib"),
        _ => panic!("unexpected archive type: {archive_type}"),
    };
    let ws = Workspace::new(name);
    let src = ws.0.join("lib.rs");
    fs::write(&src, "pub fn answer() -> u32 { 42 }").unwrap();
    let flag = archive_linker(&ws, filename, action);
    let crate_type = format!("--crate-type={archive_type},cdylib");
    let out = ws.0.join("out");
    let mut args = Vec::new();
    let request = CompileUnitRequest {
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, list(&[&crate_type, &flag], &mut args))
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&request).unwrap();
    assert!(built.success, "{}", built.stderr);
    let archive = out.join(filename);
    let shared = out.join("libprobe.so");
    for (path, kind) in [(&archive, archive_kind), (&shared, ArtifactKind::Other)] {
        let bytes = fs::read(path).unwrap();
        let artifact = built
            .artifacts
            .iter()
            .find(|a| a.mandatory && a.kind == kind && Path::new(&a.path) == path)
            .unwrap();
        assert_eq!(artifact.byte_len, u64::try_from(bytes.len()).unwrap());
        assert_eq!(artifact.digest, SnapshotHash::hash_bytes(&bytes));
    }
    fs::rename(&out, ws.0.join("control")).unwrap();
    let reply = client
        .request(&AdapterRequest::CompileUnit(request))
        .unwrap();
    assert!(fs::read(shared).unwrap().starts_with(b"\x7fELF"));
    let damaged = fs::read(&archive).unwrap();
    assert!(damaged.starts_with(b"!<arch>\n"));
    witness(&ws.0, &damaged);
    assert_archive_error(&reply, ty, &archive);
    assert_eq!(client.ping(73).unwrap(), 73);
    client.shutdown().unwrap();
}

#[test]
fn resolve_mixed_link_rejects_magic_only_rlib_over_ipc() {
    reject_damaged_rlib(
        "resolve-archive-magic",
        "truncate -s 8 out/libprobe.rlib",
        |_, damaged| assert_eq!(damaged, b"!<arch>\n"),
    );
}

#[test]
fn resolve_mixed_link_requires_the_last_rlib_member_over_ipc() {
    reject_damaged_rlib(
        "resolve-archive-tail",
        "wc -c < out/libprobe.rlib > size\ntruncate -s -1 out/libprobe.rlib",
        |root, damaged| {
            let size = fs::read_to_string(root.join("size")).unwrap();
            assert_eq!(damaged.len() + 1, size.trim().parse::<usize>().unwrap());
            assert!(damaged.windows(10).any(|name| name == b"lib.rmeta/"));
        },
    );
}

#[test]
fn resolve_mixed_link_requires_complete_embedded_metadata_over_ipc() {
    reject_damaged_rlib(
        "resolve-archive-metadata",
        r"/usr/bin/ar p out/libprobe.rlib lib.rmeta > lib.rmeta
    /usr/bin/objcopy --dump-section .rmeta=section lib.rmeta
    wc -c < section > size
    truncate -s -1 section
    /usr/bin/objcopy --update-section .rmeta=section lib.rmeta
    /usr/bin/ar r out/libprobe.rlib lib.rmeta",
        |root, damaged| {
            let member = fs::read(root.join("lib.rmeta")).unwrap();
            assert!(member.starts_with(b"\x7fELF"));
            assert!(damaged.windows(member.len()).any(|bytes| bytes == member));
            let section = fs::read(root.join("section")).unwrap();
            let size = fs::read_to_string(root.join("size")).unwrap();
            assert_eq!(section.len() + 1, size.trim().parse::<usize>().unwrap());
            assert!(section.len() > 40);
            assert!(member.windows(section.len()).any(|bytes| bytes == section));
        },
    );
}

fn split_debug_linker(ws: &Workspace) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let linker = ws.0.join("cc");
    fs::write(
        &linker,
        r#"#!/bin/sh
set -eu
/usr/bin/cc "$@"
cd "${0%/*}"
if [ -f victim ]; then
    IFS= read -r name < victim
    mv "out/$name" moved.dwo
    if [ -f decoy ]; then
        cp moved.dwo out/probe.neighbor.rcgu.dwo
    fi
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o700)).unwrap();
    linker
}

#[test]
fn contract_link_requires_every_fresh_split_debug_companion_over_ipc() {
    use crate::adapter::{AdapterRequest, AdapterResponse};

    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    for units in [1, 8] {
        let ws = Workspace::new(&format!("split-link-{units}"));
        let src = ws.0.join("main.rs");
        fs::write(
            &src,
            "mod a { #[inline(never)] pub fn add(x: u32) -> u32 { x + 1 } }
             mod b { #[inline(never)] pub fn twice(x: u32) -> u32 { x * 2 } }
             fn main() { assert_eq!(b::twice(a::add(2)), 6); }",
        )
        .unwrap();
        let linker = split_debug_linker(&ws);
        let out = ws.0.join("out");
        let mut args = Vec::new();
        let request = CompileUnitRequest {
            out_dir: out.to_str().unwrap(),
            ..compile(
                &ws,
                &src,
                list(
                    &[
                        "--crate-type=bin",
                        "-Cdebuginfo=2",
                        "-Csplit-debuginfo=unpacked",
                        &format!("-Ccodegen-units={units}"),
                        &format!("-Clinker={}", linker.display()),
                    ],
                    &mut args,
                ),
            )
        };
        let built = client.compile_unit(&request).unwrap();
        assert!(built.success, "{}", built.stderr);
        let mut companions: Vec<_> = out
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "dwo"))
            .collect();
        companions.sort_unstable();
        if units == 1 {
            assert_eq!(companions.len(), 1);
        } else {
            assert!(companions.len() > 1);
            fs::write(ws.0.join("decoy"), []).unwrap();
        }
        let claimed: Vec<_> = built
            .artifacts
            .iter()
            .filter(|a| a.kind == ArtifactKind::Dwo && a.mandatory)
            .map(|a| Path::new(&a.path))
            .collect();
        assert_eq!(claimed, companions);
        let victim = companions[0].file_name().unwrap().to_str().unwrap();
        fs::write(ws.0.join("victim"), format!("{victim}\n")).unwrap();
        fs::rename(&out, ws.0.join("control")).unwrap();
        fs::create_dir(&out).unwrap();
        fs::write(out.join("probe.stale.rcgu.dwo"), b"unrelated").unwrap();

        let reply = client
            .request(&AdapterRequest::CompileUnit(request))
            .unwrap();
        assert!(Command::new(out.join("probe")).status().unwrap().success());
        assert!(
            fs::read(ws.0.join("moved.dwo"))
                .unwrap()
                .starts_with(b"\x7fELF")
        );
        assert!(!companions[0].exists());
        assert!(companions[1..].iter().all(|path| path.is_file()));
        assert!(
            matches!(reply, AdapterResponse::Error { code: 1, .. }),
            "{reply:?}"
        );
        assert_eq!(client.ping(17).unwrap(), 17);
        let checked = client
            .compile_unit(&CompileUnitRequest {
                emit_kind: "metadata",
                check_only: true,
                ..request
            })
            .unwrap();
        assert!(checked.success, "{}", checked.stderr);
        assert_eq!(checked.artifacts.len(), 1);
        assert_eq!(checked.artifacts[0].kind, ArtifactKind::Rmeta);
    }
    client.shutdown().unwrap();
}

#[test]
fn compiler_option_errors_match_rustc_only_on_the_wire_and_leave_the_worker_usable() {
    use crate::adapter::{AdapterRequest, AdapterResponse};
    use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, read_frame, write_frame};

    let ws = Workspace::new("option-errors");
    let src = ws.0.join("main.rs");
    let out = ws.0.join("out");
    fs::write(&src, "fn main() {}\n").unwrap();
    let request = CompileUnitRequest {
        emit_kind: "metadata",
        check_only: true,
        out_dir: out.to_str().unwrap(),
        ..compile(&ws, &src, StrListView::EMPTY)
    };
    let mut child = Command::new(adapter_binary())
        .arg("--ipc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut bytes = Vec::new();
    let mut exchange = |request: AdapterRequest<'_>| {
        request.encode(&mut WireWriter::clear(&mut bytes)).unwrap();
        write_frame(child.stdin.as_mut().unwrap(), &bytes).unwrap();
        let frame = read_frame(
            child.stdout.as_mut().unwrap(),
            &mut bytes,
            DEFAULT_MAX_FRAME_BYTES,
        )
        .unwrap()
        .unwrap();
        let mut reader = WireReader::new(frame);
        let reply = AdapterResponse::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        reply
    };
    let mut args = Vec::new();
    for flags in [
        &["--edition=2099"][..],
        &["--error-format=json", "--edition=2099"],
        &["-Copt-level=wrong"],
        &["--error-format=json", "-Copt-level=wrong"],
        &["--unknown-compiler-option"],
        &["--target=unknown-crabinary-target"],
    ] {
        let reference = Command::new("rustc")
            .current_dir(&ws.0)
            .arg(&src)
            .args(["--crate-name=probe", "--emit=metadata"])
            .args(flags)
            .output()
            .unwrap();
        assert!(
            !reference.status.success() && !reference.stderr.is_empty(),
            "{flags:?}"
        );
        let reply = exchange(AdapterRequest::CompileUnit(CompileUnitRequest {
            rustc_args: list(flags, &mut args),
            ..request
        }));
        let AdapterResponse::Compiled(failed) = reply else {
            panic!("expected compiler diagnostics for {flags:?}, got {reply:?}");
        };
        assert!(!failed.success && failed.artifacts.is_empty());
        assert_eq!(Some(failed.exit_code), reference.status.code());
        assert_eq!(
            failed.stderr,
            String::from_utf8(reference.stderr).unwrap(),
            "{flags:?}"
        );
        assert!(out.read_dir().unwrap().next().is_none());
        assert_eq!(
            exchange(AdapterRequest::Ping { nonce: 37 }),
            AdapterResponse::Pong { nonce: 37 }
        );
    }
    let AdapterResponse::Compiled(built) = exchange(AdapterRequest::CompileUnit(request)) else {
        panic!("worker did not compile valid input after option failures");
    };
    assert!(built.success && built.stderr.is_empty(), "{}", built.stderr);
    assert_eq!(built.artifacts.len(), 1);
    assert_eq!(built.artifacts[0].kind, ArtifactKind::Rmeta);
    assert!(Path::new(&built.artifacts[0].path).is_file());
    assert_eq!(
        exchange(AdapterRequest::Shutdown),
        AdapterResponse::Pong { nonce: 0 }
    );
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn compile_records_positive_and_absent_inputs_and_refuses_stale_or_failed_outputs() {
    let ws = Workspace::new("outputs");
    let src = ws.0.join("main.rs");
    let stale = ws.0.join("probe-stale.dwo");
    fs::write(&stale, b"not produced by rustc").unwrap();
    fs::write(&src, "fn main() { assert_eq!(env!(\"CRABINARY_TEST_READ\"), \"yes\"); assert!(option_env!(\"CRABINARY_TEST_MISSING\").is_none()); } ").unwrap();
    let mut args = Vec::new();
    let mut env = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(
            &["--edition=2024", "--crate-type=bin", "-Cdebuginfo=2"],
            &mut args,
        ),
    );
    req.env_pairs = list(&["CRABINARY_TEST_READ", "yes"], &mut env);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&req).unwrap();
    assert!(built.success, "{}", built.stderr);
    assert!(!built.read_log.is_ordered());
    let (position, barrier) = built
        .read_log
        .first_changed(|_| panic!("unverified order must not expose any read"))
        .unwrap();
    assert_eq!((position, barrier.kind), (0, DepReadKind::Unordered));
    assert!(built.read_log.iter().any(|e| e.kind == DepReadKind::EnvVar
        && e.key == "CRABINARY_TEST_READ"
        && e.value_hash == Some(SnapshotHash::hash_bytes(b"yes"))));
    assert!(
        built
            .read_log
            .iter()
            .any(|e| e.kind == DepReadKind::AbsentEnvVar
                && e.key == "CRABINARY_TEST_MISSING"
                && e.value_hash.is_none())
    );
    assert!(
        built
            .read_log
            .iter()
            .any(|e| e.kind == DepReadKind::SourceFile && e.key == req.crate_root)
    );
    assert_eq!(built.artifacts.len(), 1);
    assert_eq!(built.artifacts[0].kind, ArtifactKind::Executable);
    assert!(
        Command::new(&built.artifacts[0].path)
            .status()
            .unwrap()
            .success()
    );
    req.env_pairs = StrListView::EMPTY;
    let failed = client.compile_unit(&req).unwrap();
    assert!(!failed.success && failed.exit_code != 0 && failed.artifacts.is_empty());
    assert_eq!(fs::read(stale).unwrap(), b"not produced by rustc");
    client.shutdown().unwrap();
}

#[test]
fn requested_codegen_flags_win_over_negotiated_dev_path_and_check_never_links() {
    let ws = Workspace::new("policy");
    let src = ws.0.join("main.rs");
    fs::write(&src, "fn main() { assert!(!cfg!(debug_assertions)); let x = std::hint::black_box(255u8); assert_eq!(x + 1, 0); }").unwrap();
    let mut args = Vec::new();
    let req = compile(
        &ws,
        &src,
        list(
            &[
                "--edition=2024",
                "--crate-type=bin",
                "-C",
                "opt-level=1",
                "-Cdebug-assertions=no",
                "-Coverflow-checks=no",
            ],
            &mut args,
        ),
    );
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&req).unwrap();
    assert!(built.success, "{}", built.stderr);
    assert_eq!(
        built.codegen_path,
        CodegenPath::Reference(FallbackReason::UserOptLevelOverride)
    );
    assert!(Command::new(ws.0.join("probe")).status().unwrap().success());
    fs::remove_file(ws.0.join("probe")).unwrap();
    let check = CompileUnitRequest {
        check_only: true,
        ..req
    };
    assert!(client.compile_unit(&check).is_err());
    assert!(!ws.0.join("probe").exists());
    client.shutdown().unwrap();
}

#[test]
fn missing_companion_and_changed_auto_traits_force_fresh_svh_across_processes() {
    let ws = Workspace::new("prior");
    let dir = Workspace::new("rebuild");
    let src = ws.0.join("lib.rs");
    let mut args = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(
            &[
                "--edition=2024",
                "--crate-type=rlib",
                "-Cdebuginfo=2",
                "-Csplit-debuginfo=unpacked",
            ],
            &mut args,
        ),
    );
    req.emit_kind = "link,metadata";
    fs::write(&src, "pub struct Handle(std::sync::Arc<u32>); #[inline(never)] pub fn get(h: &Handle) -> u32 { *h.0 }").unwrap();
    let mut worker = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let prior = worker.compile_unit(&req).unwrap();
    assert!(prior.success, "{}", prior.stderr);
    worker.shutdown().unwrap();
    let dwo = prior
        .artifacts
        .iter()
        .find(|a| a.kind == ArtifactKind::Dwo && a.mandatory)
        .unwrap();
    let bytes = fs::read(&dwo.path).unwrap();
    let mut worker = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    req.out_dir = dir.path();
    req.repack_svh = Some(prior.repack_evidence(req.config_id, ws.path()).unwrap());
    let same = worker.compile_unit(&req).unwrap();
    assert!(
        same.success && same.svh_repacked,
        "{} {:?} {:?}",
        same.stderr,
        same.i10,
        prior.i10
    );
    fs::remove_file(&dwo.path).unwrap();
    let missing = worker.compile_unit(&req).unwrap();
    assert!(missing.success && !missing.svh_repacked);
    fs::write(&dwo.path, b"corrupt companion").unwrap();
    let corrupt = worker.compile_unit(&req).unwrap();
    assert!(corrupt.success && !corrupt.svh_repacked);
    fs::write(&dwo.path, bytes).unwrap();
    fs::write(&src, "pub struct Handle(std::rc::Rc<u32>); #[inline(never)] pub fn get(h: &Handle) -> u32 { *h.0 }").unwrap();
    let changed = worker.compile_unit(&req).unwrap();
    assert!(changed.success && !changed.svh_repacked);
    assert_ne!(prior.i09.auto_traits_hash, changed.i09.auto_traits_hash);
    let dep = dir.0.join("libprobe.rlib");
    let app = ws.0.join("main.rs");
    fs::write(
        &app,
        "fn require<T: Send>() {} fn main() { require::<probe::Handle>(); }",
    )
    .unwrap();
    let mut externs = Vec::new();
    let mut args = Vec::new();
    let mut dependent = compile(
        &ws,
        &app,
        list(&["--edition=2024", "--crate-type=bin"], &mut args),
    );
    dependent.crate_name = "consumer";
    dependent.extern_rlibs = list(&["probe", dep.to_str().unwrap()], &mut externs);
    let rejection = worker.compile_unit(&dependent).unwrap();
    assert!(
        !rejection.success
            && rejection.stderr.contains("E0277")
            && rejection.stderr.contains("Send")
            && rejection.stderr.contains("main.rs:1:"),
        "{}",
        rejection.stderr
    );
    worker.shutdown().unwrap();
}

fn probe_layout_env(
    ws: &Workspace,
    cargo_home: Option<&str>,
    vars: &[(&str, &Path)],
) -> crate::adapter::AdapterResponse {
    use crate::adapter::{AdapterRequest, AdapterResponse};
    use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, read_frame, write_frame};

    let mut bytes = Vec::new();
    AdapterRequest::ProbeCargoLayout {
        workspace_root: ws.path(),
        cargo_home,
        fetch_if_missing: false,
    }
    .encode(&mut WireWriter::clear(&mut bytes))
    .unwrap();
    let mut child = Command::new(adapter_binary())
        .arg("--ipc")
        .env_remove("CARGO_HOME")
        .env_remove("HOME")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .envs(vars.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write_frame(&mut child.stdin.take().unwrap(), &bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let mut stdout = output.stdout.as_slice();
    let frame = read_frame(&mut stdout, &mut bytes, DEFAULT_MAX_FRAME_BYTES)
        .unwrap()
        .unwrap();
    let mut reader = WireReader::new(frame);
    let response = AdapterResponse::decode(&mut reader).unwrap();
    reader.finish().unwrap();
    assert_eq!(stdout, b"");
    response
}

#[test]
fn boundary_layout_rejects_only_selected_non_utf8_paths_before_config_discovery() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, symlink};

    use crate::adapter::AdapterResponse;

    let root = Path::new("/tmp").join(format!("worker-layout-bytes-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let ws = Workspace(root);
    let storage = ws.0.join("storage");
    let home = storage.join(".cargo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(storage.join("vendor")).unwrap();
    let config = home.join("config.toml");
    fs::write(
        &config,
        "[build]\ntarget-dir = 'out'\n[source.local]\ndirectory = 'vendor'\n",
    )
    .unwrap();
    let valid = ws.0.join("alias-\u{fffd}");
    let invalid = ws.0.join(OsStr::from_bytes(b"alias-\xff"));
    symlink(&storage, &valid).unwrap();
    symlink(&storage, &invalid).unwrap();
    let valid_home = valid.join(".cargo");
    let invalid_home = invalid.join(".cargo");
    let selected = Some(valid_home.to_str().unwrap());
    let AdapterResponse::CargoLayout {
        cargo_home,
        vendor_dir,
        target_dir,
        config_files,
        ..
    } = probe_layout_env(&ws, selected, &[("CARGO_HOME", &invalid_home)])
    else {
        panic!("an explicit Cargo home must override the environment");
    };
    assert_eq!(Path::new(&cargo_home), home);
    assert_eq!(vendor_dir.map(PathBuf::from), Some(valid.join("vendor")));
    assert_eq!(Path::new(&target_dir), valid.join("out"));
    let logical_config = valid_home.join("config.toml");
    assert!(
        config_files
            .iter()
            .any(|file| Path::new(file) == logical_config)
    );

    let reply = probe_layout_env(
        &ws,
        None,
        &[
            ("HOME", &invalid),
            ("CARGO_HOME", &valid_home),
            ("CARGO_BUILD_TARGET_DIR", &invalid),
            ("CARGO_TARGET_DIR", Path::new("chosen")),
        ],
    );
    std::assert_matches!(reply, AdapterResponse::CargoLayout { cargo_home, target_dir, .. }
        if Path::new(&cargo_home) == home && Path::new(&target_dir) == ws.0.join("chosen"));

    let reject_selected = || {
        let replies = [
            ("CARGO_HOME", &invalid_home, None),
            ("HOME", &invalid, None),
            ("CARGO_TARGET_DIR", &invalid, selected),
            ("CARGO_BUILD_TARGET_DIR", &invalid, selected),
        ]
        .map(|(key, path, override_home)| {
            (key, probe_layout_env(&ws, override_home, &[(key, path)]))
        });
        assert!(
            replies.iter().all(|(_, reply)| matches!(reply,
                AdapterResponse::Error { code: 1, message } if message.contains("UTF-8")
            )),
            "{replies:?}"
        );
    };
    reject_selected();
    fs::write(config, "[invalid").unwrap();
    reject_selected();
}

#[test]
fn offline_layout_matches_vendor_identity_and_rejects_wrong_versions() {
    let ws = Workspace::new("vendor");
    let home = Workspace::new("home");
    let vendor = ws.0.join("vendor/fixture");
    fs::create_dir_all(&vendor).unwrap();
    let path = vendor.join("Cargo.toml");
    fs::write(
        &path,
        "[package]\nname = \"fixture\"\nversion = \"2.1.0\"\n",
    )
    .unwrap();
    let source = "registry+https://example.invalid/custom";
    fs::create_dir_all(ws.0.join(".cargo")).unwrap();
    fs::write(ws.0.join(".cargo/config.toml"), "[source.custom]\nregistry = \"https://example.invalid/custom\"\nreplace-with = \"local\"\n[source.local]\ndirectory = \"vendor\"\n").unwrap();
    let package_hash = "1".repeat(64);
    fs::write(vendor.join(".cargo-checksum.json"), format!(r#"{{"files":{{"Cargo.toml":"50c21c0cd126fa722c94c110947812070c046ddf25b415c1cb34f7af13e33db3"}},"package":"{package_hash}"}}"#)).unwrap();
    let lock = format!(
        "version = 4\n[[package]]\nname = \"fixture\"\nversion = \"2.1.0\"\nsource = \"{source}\"\nchecksum = \"{package_hash}\"\n[[package]]\nname = \"fixture\"\nversion = \"1.0.0\"\nsource = \"{source}\"\nchecksum = \"{package_hash}\"\n"
    );
    fs::write(ws.0.join("Cargo.lock"), lock).unwrap();
    let mut worker = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let layout = worker
        .probe_cargo_layout(ws.path(), Some(home.path()), false)
        .unwrap();
    assert_eq!(
        layout.manifests,
        [crate::adapter::DependencyManifestPath {
            name: "fixture".to_owned(),
            version: "2.1.0".to_owned(),
            source: source.to_owned(),
            path: path.display().to_string()
        }]
    );
    worker.shutdown().unwrap();
}

#[test]
fn offline_inventory_skips_missing_directory_packages_but_rejects_tampering_and_recovers() {
    use crate::adapter::DependencyManifestPath;
    use crate::error::CrabinaryError;

    let ws = Workspace::new("inventory");
    let home = Workspace::new("inventory-home");
    fs::create_dir(ws.0.join("src")).unwrap();
    fs::write(ws.0.join("src/lib.rs"), "").unwrap();
    fs::write(
        ws.0.join("Cargo.toml"),
        "[workspace]\n[package]\nname = \"app\"\nversion = \"0.1.0\"\n\
         [dependencies]\ncodec = \"=1.0.0\"\nfixture = \"=2.1.0\"\n",
    )
    .unwrap();
    fs::create_dir(ws.0.join(".cargo")).unwrap();
    fs::write(
        ws.0.join(".cargo/config.toml"),
        "[net]\noffline = true\n[source.crates-io]\nreplace-with = \"local\"\n\
         [source.local]\ndirectory = \"vendor\"\n",
    )
    .unwrap();
    let source = "registry+https://github.com/rust-lang/crates.io-index";
    let codec_hash = "a".repeat(64);
    let fixture_hash = "1".repeat(64);
    fs::write(
        ws.0.join("Cargo.lock"),
        format!(
            "version = 4\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n\
             dependencies = [\"codec\", \"fixture\"]\n\
             [[package]]\nname = \"fixture\"\nversion = \"2.1.0\"\n\
             source = \"{source}\"\nchecksum = \"{fixture_hash}\"\n\
             [[package]]\nname = \"codec\"\nversion = \"1.0.0\"\n\
             source = \"{source}\"\nchecksum = \"{codec_hash}\"\n"
        ),
    )
    .unwrap();

    let install = |name: &str, manifest: &str, digest: &str, package: &str| {
        let dir = ws.0.join("vendor").join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
        fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        fs::write(
            dir.join(".cargo-checksum.json"),
            format!(r#"{{"files":{{"Cargo.toml":"{digest}","src/lib.rs":"{empty}"}},"package":"{package}"}}"#),
        )
        .unwrap();
    };
    install(
        "codec",
        "[package]\nname = \"codec\"\nversion = \"1.0.0\"\n",
        "d84e601b7d164e1ec26be14248341b0fff97c6dd79cfca97c655db361e379cb6",
        &codec_hash,
    );
    let codec = DependencyManifestPath {
        name: "codec".to_owned(),
        version: "1.0.0".to_owned(),
        source: source.to_owned(),
        path: ws.0.join("vendor/codec/Cargo.toml").display().to_string(),
    };
    let mut worker =
        AdapterClient::spawn_with_env(adapter_binary(), &[("PATH", home.path())]).unwrap();
    let mut probe = |fetch| worker.probe_cargo_layout(ws.path(), Some(home.path()), fetch);
    let assert_source_rejection = |error| {
        std::assert_matches!(
            error,
            CrabinaryError::AdapterFailed { status: Some(1), detail }
                if detail.contains("Cargo source")
        );
    };
    assert_eq!(
        probe(false).unwrap().manifests.as_slice(),
        std::slice::from_ref(&codec)
    );
    assert_source_rejection(probe(true).unwrap_err());

    let manifest = "[package]\nname = \"fixture\"\nversion = \"2.1.0\"\n";
    install(
        "fixture",
        &format!("{manifest}edition = \"2024\"\n"),
        "50c21c0cd126fa722c94c110947812070c046ddf25b415c1cb34f7af13e33db3",
        &fixture_hash,
    );
    assert_source_rejection(probe(false).unwrap_err());

    let path = ws.0.join("vendor/fixture/Cargo.toml");
    fs::write(&path, manifest).unwrap();
    let mut restored = probe(false).unwrap().manifests;
    restored.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let fixture = DependencyManifestPath {
        name: "fixture".to_owned(),
        version: "2.1.0".to_owned(),
        source: source.to_owned(),
        path: path.display().to_string(),
    };
    assert_eq!(restored, [codec, fixture]);
    worker.shutdown().unwrap();
}

#[test]
fn syntax_recovers_completed_items_and_semantic_rename_never_replaces_path_prefixes() {
    let ws = Workspace::new("recovery");
    let mut syntax = worker("syntax");
    let partial = "pub struct Survives;\r\nfn unfinished(";
    let result = syntax
        .inspect_overlay(&overlay(&ws, partial, OverlayQuery::DocumentSymbols))
        .unwrap();
    assert!(!result.complete);
    let symbols = DocumentSymbolsPayload::from_payload_bytes(&result.payload).unwrap();
    assert!(symbols.0.iter().any(|item| item.name == "Survives"));
    syntax.shutdown().unwrap();
    let mut semantic = worker("semantic");
    let text = "mod math { pub fn add() {} }\r\npub fn f() { math::add(); }";
    let query = OverlayQuery::Rename {
        byte_offset: u32::try_from(text.rfind("add").unwrap()).unwrap(),
        new_name: "sum",
    };
    let mut req = overlay(&ws, text, query);
    req.trusted = true;
    let answer = semantic.inspect_overlay(&req).unwrap();
    let rename = crate::adapter::RenamePayload::from_payload_bytes(&answer.payload).unwrap();
    assert!(answer.complete && rename.refusal_reason.is_none());
    assert_eq!(rename.edits.len(), 2);
    for edit in rename.edits {
        assert_eq!(
            &text[edit.byte_start as usize..edit.byte_end as usize],
            "add"
        );
        assert_eq!(edit.expected_file_hash, Some(req.overlay_hash));
    }
    semantic.shutdown().unwrap();
}

fn assert_callback_route(name: &str, source: &str, expected: CodegenPath) {
    let ws = Workspace::new(name);
    let src = ws.0.join("lib.rs");
    fs::write(&src, source).unwrap();
    let mut args = Vec::new();
    let req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let result = client.compile_unit(&req).unwrap();
    client.shutdown().unwrap();
    assert!(result.success, "{name}: {}", result.stderr);
    assert_eq!(result.codegen_path, expected, "{name}");
}

#[test]
fn pinned_external_pointer_call_requires_reference() {
    assert_callback_route(
        "external-pointer",
        r#"pub fn invoke(f: extern "C" fn() -> u32) -> u32 { f() }"#,
        CodegenPath::Reference(FallbackReason::ExternalAbiBoundary),
    );
}

#[test]
fn pinned_nested_aliased_pointer_call_uses_adjusted_abi() {
    assert_callback_route(
        "external-alias",
        r#"pub type Callback = extern "C-unwind" fn() -> u32;
           pub fn invoke(f: &Callback) -> u32 {
               let nested = || f();
               nested()
           }"#,
        CodegenPath::Reference(FallbackReason::ExternalAbiBoundary),
    );
}

#[test]
fn pinned_rust_callbacks_keep_dev_policy_even_with_unused_external_pointer() {
    let dev = CodegenPath::DevPolicy {
        version: DevPolicyVersion::V1,
        passes: PassMask::ALL,
    };
    assert_callback_route(
        "rust-pointer",
        "pub fn invoke(f: fn() -> u32) -> u32 { f() }",
        dev,
    );
    assert_callback_route(
        "rust-alias",
        r#"pub type Callback = fn() -> u32;
           pub fn invoke(f: &Callback, _: extern "C" fn() -> u32) -> u32 {
               let nested = || f();
               nested()
           }"#,
        dev,
    );
}

#[test]
fn pinned_imported_external_method_requires_reference_for_both_call_forms() {
    let ws = Workspace::new("imported-abi");
    let api = ws.0.join("api.rs");
    fs::write(
        &api,
        r#"#[repr(transparent)] pub struct Api(pub u32);
           impl Api { pub extern "C" fn call(self) -> u32 { self.0 } }"#,
    )
    .unwrap();
    let mut args = Vec::new();
    let flags = list(&["--edition=2024", "--crate-type=rlib"], &mut args);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let library = client
        .compile_unit(&CompileUnitRequest {
            crate_name: "api",
            ..compile(&ws, &api, flags)
        })
        .unwrap();
    assert!(library.success, "{}", library.stderr);
    let src = ws.0.join("lib.rs");
    let mut externs = Vec::new();
    let req = CompileUnitRequest {
        extern_rlibs: list(
            &["api", ws.0.join("libapi.rlib").to_str().unwrap()],
            &mut externs,
        ),
        ..compile(&ws, &src, flags)
    };
    for call in ["api::Api::call(api::Api(7))", "api::Api(7).call()"] {
        fs::write(&src, format!("pub fn invoke() -> u32 {{ {call} }}")).unwrap();
        let result = client.compile_unit(&req).unwrap();
        assert!(result.success, "{call}: {}", result.stderr);
        assert_eq!(
            result.codegen_path,
            CodegenPath::Reference(FallbackReason::ExternalAbiBoundary),
            "{call}"
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn native_routes_preserve_external_abi_and_distinguish_test_from_check() {
    let ws = Workspace::new("abi");
    let src = ws.0.join("lib.rs");
    fs::write(&src, "#![crate_type = \"cdylib\"]\npub fn hidden() {}").unwrap();
    let mut args = Vec::new();
    let req = compile(&ws, &src, list(&["--edition=2024"], &mut args));
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let external = client.compile_unit(&req).unwrap();
    assert!(external.success, "{}", external.stderr);
    assert_eq!(
        external.codegen_path,
        CodegenPath::Reference(FallbackReason::ExternalAbiBoundary)
    );
    fs::write(&src, "#[cfg(test)] #[test] fn checks() { let n=std::hint::black_box(255u8); assert!(std::panic::catch_unwind(|| n + 1).is_err()); }").unwrap();
    let mut test_args = Vec::new();
    let test = CompileUnitRequest {
        rustc_args: list(
            &["--edition=2024", "--test", "-Cdebuginfo=2"],
            &mut test_args,
        ),
        ..req
    };
    let checked = client
        .compile_unit(&CompileUnitRequest {
            check_only: true,
            emit_kind: "metadata",
            ..test
        })
        .unwrap();
    assert!(
        checked.success
            && checked
                .artifacts
                .iter()
                .all(|f| f.kind == ArtifactKind::Rmeta),
        "{}",
        checked.stderr
    );
    assert!(!ws.0.join("probe").exists());
    let harness = client.compile_unit(&test).unwrap();
    assert!(harness.success, "{}", harness.stderr);
    assert_eq!(harness.codegen_path, test.codegen_path);
    let ran = Command::new(ws.0.join("probe"))
        .args(["--exact", "checks"])
        .output()
        .unwrap();
    assert!(ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("1 passed"));
    fs::write(
        &src,
        "fn unused() { let owned = String::new(); drop(owned); drop(owned); }",
    )
    .unwrap();
    let rejected = client.compile_unit(&test).unwrap();
    assert!(
        !rejected.success && rejected.artifacts.is_empty() && rejected.stderr.contains("E0382"),
        "{}",
        rejected.stderr
    );
    client.shutdown().unwrap();
}

#[test]
fn navigation_does_not_typecheck_unrelated_bodies_or_hide_errors_from_diagnostics() {
    let ws = Workspace::new("local-typeck");
    fs::write(
        ws.0.join("other.rs"),
        "fn unrelated() { let _: u32 = false; }",
    )
    .unwrap();
    let text = "mod other; pub fn target() -> u8 { 1 } pub fn f() -> u8 { target() }";
    let mut semantic = worker("semantic");
    let req = overlay(
        &ws,
        text,
        OverlayQuery::Definition {
            byte_offset: u32::try_from(text.rfind("target").unwrap()).unwrap(),
        },
    );
    let local = semantic.inspect_overlay(&req).unwrap();
    assert!(local.complete, "{:?}", local.diagnostics);
    let links = LocationsPayload::from_payload_bytes(&local.payload).unwrap();
    let target = &links.0[0];
    assert_eq!(
        &text[target.byte_start as usize..target.byte_end as usize],
        "target"
    );
    let diagnostics = semantic
        .inspect_overlay(&InspectOverlayRequest {
            query: OverlayQuery::SemanticDiagnostics,
            ..req
        })
        .unwrap();
    assert!(
        !diagnostics.complete
            && diagnostics
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0308"))
    );
    semantic.shutdown().unwrap();
}

#[test]
fn closed_source_drift_rejects_every_rename_edit_even_when_the_identifier_is_unchanged() {
    let ws = Workspace::new("closed-drift");
    let helper = ws.0.join("helper.rs");
    fs::write(&helper, "pub fn source() -> u32 { 1 }").unwrap();
    let text = "mod helper; pub fn get() -> u32 { helper::source() }";
    let mut worker = worker("semantic");
    let query = OverlayQuery::Rename {
        byte_offset: u32::try_from(text.find("source").unwrap()).unwrap(),
        new_name: "replacement",
    };
    let req = overlay(&ws, text, query);
    let mut rename = || {
        let reply = worker.inspect_overlay(&req).unwrap();
        crate::adapter::RenamePayload::from_payload_bytes(&reply.payload).unwrap()
    };
    let ready = rename();
    assert_eq!(ready.edits.len(), 2);
    assert!(ready.edits.iter().any(|edit| edit.expected_file_hash
        == Some(SnapshotHash::hash_bytes(b"pub fn source() -> u32 { 1 }"))));
    fs::write(&helper, "pub fn source() -> u32 { 2 }").unwrap();
    let rejected = rename();
    assert!(rejected.edits.is_empty() && rejected.refusal_reason.is_some());
    worker.shutdown().unwrap();
}

#[test]
fn repair_syntax_distinguishes_leading_parents_but_not_in_root_cancellation() {
    use crate::adapter::UnsavedOverlay;
    let mut syntax = worker("syntax");
    let document = |path: &str, text: &str| {
        UnsavedOverlay::new(
            SavedDisk(SnapshotHash::hash_bytes(b"base")),
            8,
            4,
            PathBuf::from(path),
            3,
            text.to_owned(),
        )
    };
    syntax
        .sync_overlay(&document("lib.rs", "struct Here;"))
        .unwrap();
    syntax
        .sync_overlay(&document("../../lib.rs", "struct Elsewhere;"))
        .unwrap();
    assert!(
        syntax
            .sync_overlay(&document("a/../lib.rs", "struct Conflict;"))
            .is_err()
    );
    syntax.shutdown().unwrap();
}

#[test]
fn repair_syntax_uses_requested_edition_for_initial_and_recovery_parses() {
    let mut syntax = worker("syntax");
    let ws = Workspace::new("syntax-editions");
    for (version, flag, accepted) in [
        (4, &["--edition=2021"][..], true),
        (5, &["--edition", "2024"][..], false),
        (6, &["--edition", "2021"][..], true),
    ] {
        let mut args = Vec::new();
        let req = InspectOverlayRequest {
            document_version: version * 2,
            rustc_args: list(flag, &mut args),
            ..overlay(&ws, "pub fn gen() {}", OverlayQuery::SyntaxDiagnostics)
        };
        let parsed = syntax.inspect_overlay(&req).unwrap();
        assert_eq!(parsed.complete, accepted, "{:?}", parsed.diagnostics);
        assert_eq!(
            parsed.diagnostics.iter().any(|d| d.severity == 1),
            !accepted
        );
        if accepted {
            let recovered = syntax
                .inspect_overlay(&InspectOverlayRequest {
                    document_version: version * 2 + 1,
                    rustc_args: req.rustc_args,
                    ..overlay(
                        &ws,
                        "pub fn gen() {} fn unfinished(",
                        OverlayQuery::DocumentSymbols,
                    )
                })
                .unwrap();
            assert!(!recovered.complete);
            assert!(
                DocumentSymbolsPayload::from_payload_bytes(&recovered.payload)
                    .unwrap()
                    .0
                    .iter()
                    .any(|s| s.name == "gen")
            );
        }
    }
    syntax.shutdown().unwrap();
}

#[test]
fn repair_rename_validates_keywords_in_the_active_edition() {
    let mut semantic = worker("semantic");
    let ws = Workspace::new("rename-edition");
    for (flag, accepted) in [("--edition=2021", true), ("--edition=2024", false)] {
        let mut args = Vec::new();
        let req = InspectOverlayRequest {
            rustc_args: list(&[flag], &mut args),
            ..overlay(
                &ws,
                "pub fn old() {}",
                OverlayQuery::Rename {
                    byte_offset: 7,
                    new_name: "gen",
                },
            )
        };
        let reply = semantic.inspect_overlay(&req).unwrap();
        let payload = crate::adapter::RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert_eq!(payload.refusal_reason.is_none(), accepted);
        assert_eq!(payload.edits.len(), usize::from(accepted));
    }
    semantic.shutdown().unwrap();
}

#[test]
fn repair_rename_edits_each_import_and_reexport_and_recompiles() {
    let mut semantic = worker("semantic");
    let ws = Workspace::new("rename-import");
    for (version, text, expected) in [
        (
            4,
            "mod m { pub fn f() {} } use m::f; pub fn g() { f(); }",
            "mod m { pub fn renamed() {} } use m::renamed; pub fn g() { renamed(); }",
        ),
        (
            5,
            "mod m { pub fn f() {} } mod api { pub use crate::m::{f}; } pub fn g() { api::f(); }",
            "mod m { pub fn renamed() {} } mod api { pub use crate::m::{renamed}; } pub fn g() { api::renamed(); }",
        ),
    ] {
        let req = InspectOverlayRequest {
            document_version: version,
            trusted: true,
            ..overlay(
                &ws,
                text,
                OverlayQuery::Rename {
                    byte_offset: u32::try_from(text.find("f()").unwrap()).unwrap(),
                    new_name: "renamed",
                },
            )
        };
        let reply = semantic.inspect_overlay(&req).unwrap();
        let mut payload =
            crate::adapter::RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            reply.complete && payload.refusal_reason.is_none(),
            "{payload:?}"
        );
        let mut edited = text.to_owned();
        payload
            .edits
            .sort_by_key(|edit| std::cmp::Reverse(edit.byte_start));
        for edit in payload.edits {
            assert_eq!(edit.expected_file_hash, Some(req.overlay_hash));
            edited.replace_range(
                edit.byte_start as usize..edit.byte_end as usize,
                &edit.new_text,
            );
        }
        fs::write(ws.0.join("lib.rs"), &edited).unwrap();
        let checked = Command::new("rustc")
            .current_dir(&ws.0)
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=metadata",
                "lib.rs",
            ])
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{edited}\n{}",
            String::from_utf8_lossy(&checked.stderr)
        );
        assert_eq!(edited, expected);
    }
    semantic.shutdown().unwrap();
}

#[test]
fn repair_rename_refuses_the_whole_edit_for_aliases_or_expanded_references() {
    let mut semantic = worker("semantic");
    let ws = Workspace::new("rename-ambiguous");
    for (version, text) in [
        (4, "mod m { pub fn f() {} } pub use m::f as alias;"),
        (
            5,
            "pub fn f() {} macro_rules! invoke { () => { f() } } pub fn g() { invoke!(); }",
        ),
        (
            6,
            "mod m { pub fn f() {} } use m::f as alias; pub fn g() { alias(); }",
        ),
    ] {
        let req = InspectOverlayRequest {
            document_version: version,
            trusted: true,
            ..overlay(
                &ws,
                text,
                OverlayQuery::Rename {
                    byte_offset: u32::try_from(text.find("f()").unwrap()).unwrap(),
                    new_name: "renamed",
                },
            )
        };
        let reply = semantic.inspect_overlay(&req).unwrap();
        let payload = crate::adapter::RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            payload.refusal_reason.is_some() && payload.edits.is_empty(),
            "{text}: {payload:?}"
        );
    }
    semantic.shutdown().unwrap();
}

#[test]
fn repair_completion_excludes_unrelated_bodies_later_lets_and_sibling_blocks() {
    let mut semantic = worker("semantic");
    let ws = Workspace::new("completion-locals");
    let text = "mod sibling { fn inaccessible() {} } fn first(){ let hidden = 1; } fn second(arg:u8){ let prior = arg; { let gone = 2; } let here = 2; }";
    let req = overlay(
        &ws,
        text,
        OverlayQuery::Completion {
            byte_offset: u32::try_from(text.find("let here").unwrap()).unwrap(),
        },
    );
    let reply = semantic.inspect_overlay(&req).unwrap();
    let payload = crate::adapter::CompletionPayload::from_payload_bytes(&reply.payload).unwrap();
    for name in ["arg", "prior", "first"] {
        assert!(
            payload.items.iter().any(|i| i.label == name),
            "{name}: {payload:?}"
        );
    }
    assert!(
        !payload.items.iter().any(|i| matches!(
            i.label.as_str(),
            "hidden" | "here" | "gone" | "inaccessible"
        )),
        "{payload:?}"
    );
    semantic.shutdown().unwrap();
}

#[test]
fn repair_dot_completion_uses_resolved_shadow_and_only_accessible_receiver_methods() {
    let mut semantic = worker("semantic");
    let ws = Workspace::new("completion-shadow");
    let text = "struct A; impl A { fn alpha(&self) {} } struct B; impl B { fn beta(&self) {} fn free() {} } fn f() { let x = A; { let x = B; x.beta(); } x.alpha(); }";
    for (method, other) in [("beta", "alpha"), ("alpha", "beta")] {
        let byte_offset = u32::try_from(text.rfind(method).unwrap()).unwrap();
        let reply = semantic
            .inspect_overlay(&overlay(
                &ws,
                text,
                OverlayQuery::Completion { byte_offset },
            ))
            .unwrap();
        let payload =
            crate::adapter::CompletionPayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            payload.items.iter().any(|i| i.label == method),
            "{payload:?}"
        );
        assert!(
            !payload
                .items
                .iter()
                .any(|i| i.label == other || i.label == "free" || i.label == "f"),
            "{payload:?}"
        );
    }
    semantic.shutdown().unwrap();
}

#[test]
fn repair_environment_selector_cuts_off_before_an_obsolete_include() {
    let ws = Workspace::new("include-env");
    let src = ws.0.join("lib.rs");
    let old = ws.0.join("old.rs");
    fs::write(&src, "include!(env!(\"GENERATED_RS\"));").unwrap();
    fs::write(&old, "pub fn value() -> u32 { 1 }").unwrap();
    fs::write(ws.0.join("new.rs"), "pub fn value() -> u32 { 2 }").unwrap();
    let mut args = Vec::new();
    let mut env = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    req.env_pairs = list(&["GENERATED_RS", "old.rs"], &mut env);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&req).unwrap();
    assert!(built.success, "{}", built.stderr);
    assert!(
        built
            .read_log
            .iter()
            .any(|entry| entry.kind == DepReadKind::EnvVar && entry.key == "GENERATED_RS")
    );
    assert!(
        built
            .read_log
            .iter()
            .any(|entry| Path::new(entry.key) == old)
    );
    fs::remove_file(&old).unwrap();
    let changed = built.read_log.first_changed(|entry| {
        assert_ne!(Path::new(entry.key), old, "obsolete include probed");
        Some(
            if entry.kind == DepReadKind::EnvVar && entry.key == "GENERATED_RS" {
                Some(SnapshotHash::hash_bytes(b"new.rs"))
            } else {
                entry.value_hash
            },
        )
    });
    assert!(changed.is_some());
    assert!(built.read_log.is_ordered());
    assert_eq!(changed.unwrap().1.kind, DepReadKind::EnvVar);
    let mut new_env = Vec::new();
    req.env_pairs = list(&["GENERATED_RS", "new.rs"], &mut new_env);
    let current = client.compile_unit(&req).unwrap();
    assert!(
        current.success
            && current
                .read_log
                .iter()
                .any(|entry| Path::new(entry.key) == ws.0.join("new.rs")),
        "{}",
        current.stderr
    );
    client.shutdown().unwrap();
}

#[test]
fn repair_vendor_requires_exact_replacement_and_locked_checksum_for_each_origin() {
    use std::fmt::Write as _;
    let ws = Workspace::new("vendor-origins");
    let home = Workspace::new("origin-home");
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let manifest = "[package]\nname = \"codec\"\nversion = \"1.0.0\"\n";
    let mut lock = String::from("version = 4\n");
    let mut config = String::new();
    for (origin, dir, digest) in [
        ("one", "vendor", "a".repeat(64)),
        ("two", "alt", "b".repeat(64)),
    ] {
        let path = ws.0.join(dir).join("codec");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("Cargo.toml"), manifest).unwrap();
        fs::write(path.join(".cargo-checksum.json"), format!(r#"{{"files":{{"Cargo.toml":"d84e601b7d164e1ec26be14248341b0fff97c6dd79cfca97c655db361e379cb6"}},"package":"{digest}"}}"#)).unwrap();
        write!(lock, "[[package]]\nname = \"codec\"\nversion = \"1.0.0\"\nsource = \"registry+https://example.invalid/{origin}\"\nchecksum = \"{digest}\"\n").unwrap();
        write!(config, "[source.{origin}]\nregistry = \"https://example.invalid/{origin}\"\nreplace-with = \"{dir}\"\n[source.{dir}]\ndirectory = \"{dir}\"\n").unwrap();
    }
    fs::write(ws.0.join("Cargo.lock"), lock).unwrap();
    let mut probe = || client.probe_cargo_layout(ws.path(), Some(home.path()), false);
    assert!(
        probe().unwrap().manifests.is_empty(),
        "unconfigured vendor is not a source"
    );
    fs::create_dir_all(ws.0.join(".cargo")).unwrap();
    let cfg = ws.0.join(".cargo/config.toml");
    fs::write(&cfg, &config).unwrap();
    let found = probe().unwrap();
    for (origin, dir) in [("one", "vendor"), ("two", "alt")] {
        let item = found
            .manifests
            .iter()
            .find(|m| m.source == format!("registry+https://example.invalid/{origin}"))
            .unwrap();
        assert_eq!(
            Path::new(&item.path),
            ws.0.join(dir).join("codec/Cargo.toml")
        );
    }
    fs::write(
        &cfg,
        config.replace("replace-with = \"alt\"", "replace-with = \"vendor\""),
    )
    .unwrap();
    assert!(
        probe().is_err(),
        "a replacement may not override the lock checksum"
    );
    fs::write(&cfg, format!("{config}\n[source.conflict]\nregistry = \"https://example.invalid/one\"\nreplace-with = \"alt\"\n")).unwrap();
    assert!(probe().is_err(), "ambiguous replacement");
    fs::write(&cfg, config).unwrap();
    fs::write(
        ws.0.join("vendor/codec/Cargo.toml"),
        format!("{manifest}edition = \"2024\"\n"),
    )
    .unwrap();
    assert!(
        probe().is_err(),
        "vendor checksum must cover the manifest bytes"
    );
    client.shutdown().unwrap();
}

#[test]
fn repair_same_host_registry_cache_cannot_impersonate_another_index() {
    let ws = Workspace::new("same-host");
    let home = Workspace::new("same-host-home");
    let dir = home
        .0
        .join("registry/src/example.invalid-unrelated/codec-1.0.0");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".cargo-ok"), r#"{"v":1}"#).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"codec\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    fs::write(ws.0.join("Cargo.lock"), format!("version = 4\n[[package]]\nname = \"codec\"\nversion = \"1.0.0\"\nsource = \"registry+https://example.invalid/custom\"\nchecksum = \"{}\"\n", "a".repeat(64))).unwrap();
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let found = client
        .probe_cargo_layout(ws.path(), Some(home.path()), false)
        .unwrap();
    assert!(found.manifests.is_empty(), "{:?}", found.manifests);
    client.shutdown().unwrap();
}

#[test]
fn repair_checked_mir_reuses_invariant_work_but_recomputes_cfg_and_new_bodies() {
    use crate::adapter::DevMirQueries;
    let ws = Workspace::new("dev-test-query");
    let src = ws.0.join("lib.rs");
    let source = r"
        #[inline(never)] pub fn helper(n: u32) -> u32 { n + 1 }
        #[inline(never)] pub fn branch() -> u32 { if cfg!(test) { 9 } else { 3 } }
        #[cfg(test)] #[test] fn harness_only() { assert_eq!(helper(branch()), 10); }
    ";
    fs::write(&src, source).unwrap();
    let mut dev_args = Vec::new();
    let dev = compile(
        &ws,
        &src,
        list(
            &["--edition=2024", "--crate-type=rlib", "-Cmetadata=dev"],
            &mut dev_args,
        ),
    );
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let lib = client.compile_unit(&dev).unwrap();
    assert!(lib.success, "{}", lib.stderr);
    client.shutdown().unwrap();
    let mut test_args = Vec::new();
    let test = CompileUnitRequest {
        unit_id: UnitId(SnapshotHash::hash_bytes(b"unit-test")),
        config_id: ConfigId(SnapshotHash::hash_bytes(b"harness")),
        rustc_args: list(
            &["--edition=2024", "--test", "-Cmetadata=harness"],
            &mut test_args,
        ),
        dev_queries: Some(DevMirQueries(&lib.mir_queries.records)),
        ..dev
    };
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&test).unwrap();
    assert!(built.success && !built.svh_repacked, "{}", built.stderr);
    assert_ne!(built.unit_id, lib.unit_id);
    let has = |paths: &[String], name: &str| {
        paths
            .iter()
            .any(|path| path.rsplit("::").next() == Some(name))
    };
    assert!(
        has(&built.mir_queries.reused, "helper"),
        "no checked dev hit: {:?}",
        built.mir_queries
    );
    assert!(has(&lib.mir_queries.computed, "helper") && has(&lib.mir_queries.computed, "branch"));
    assert!(!has(&built.mir_queries.computed, "helper"));
    for fresh in ["branch", "harness_only"] {
        assert!(
            has(&built.mir_queries.computed, fresh) && !has(&built.mir_queries.reused, fresh),
            "{:?}",
            built.mir_queries
        );
    }
    let run = Command::new(ws.0.join("probe"))
        .args(["--exact", "harness_only"])
        .output()
        .unwrap();
    assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"));
    let mut damaged = lib.mir_queries.records.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let cold = client
        .compile_unit(&CompileUnitRequest {
            dev_queries: Some(DevMirQueries(&damaged)),
            ..test
        })
        .unwrap();
    assert!(
        cold.success
            && cold.mir_queries.reused.is_empty()
            && has(&cold.mir_queries.computed, "helper")
    );
    fs::write(&src, source.replace("n + 1", "n + 2")).unwrap();
    let changed = client.compile_unit(&test).unwrap();
    assert!(
        changed.success
            && has(&changed.mir_queries.computed, "helper")
            && !has(&changed.mir_queries.reused, "helper")
    );
    fs::write(
        &src,
        format!("{source}\n#[cfg(test)] fn unused() {{ let _: u8 = false; }}"),
    )
    .unwrap();
    let error = client.compile_unit(&test).unwrap();
    assert!(
        !error.success && error.artifacts.is_empty() && error.stderr.contains("E0308"),
        "{}",
        error.stderr
    );
    client.shutdown().unwrap();
}

#[test]
fn repair_manifest_lints_keep_dev_eligibility_and_user_opt_level_zero_wins() {
    let ws = Workspace::new("manifest-lints");
    let src = ws.0.join("lib.rs");
    fs::write(&src, "pub fn value() -> u32 { 7 }").unwrap();
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let mut flags = vec![
        "--edition=2024",
        "--crate-type=rlib",
        "--allow=unused",
        "--warn=missing_docs",
        "--deny=unused_variables",
        "--forbid=unsafe_code",
        "--check-cfg",
        "cfg(custom)",
    ];
    for overrides in [
        &[][..],
        &["--codegen", "opt-level=0"][..],
        &["--codegen=opt-level=0"][..],
    ] {
        flags.extend_from_slice(overrides);
        let mut buf = Vec::new();
        let request = compile(&ws, &src, list(&flags, &mut buf));
        let result = client.compile_unit(&request).unwrap();
        assert!(result.success, "{}", result.stderr);
        assert_eq!(
            result.codegen_path,
            if overrides.is_empty() {
                request.codegen_path
            } else {
                CodegenPath::Reference(FallbackReason::UserOptLevelOverride)
            }
        );
        flags.truncate(flags.len() - overrides.len());
    }
    client.shutdown().unwrap();
}

#[test]
fn repair_rename_refuses_unindexed_uses_and_shorthand_with_two_bindings() {
    let mut semantic = worker("semantic");
    let ws = Workspace::new("rename-unmapped");
    for (version, text, cursor) in [
        (
            4,
            "struct Pair { field: u8 } fn f(field: u8) -> Pair { Pair { field } }",
            "field: u8)",
        ),
        (
            5,
            "pub fn old() {} macro_rules! trigger { () => { old() } }",
            "old()",
        ),
        (
            6,
            "struct Pair { field: u8 } fn f(p: Pair) -> u8 { p.field }",
            "field: u8",
        ),
    ] {
        let req = InspectOverlayRequest {
            document_version: version,
            trusted: true,
            ..overlay(
                &ws,
                text,
                OverlayQuery::Rename {
                    byte_offset: u32::try_from(text.find(cursor).unwrap()).unwrap(),
                    new_name: "renamed",
                },
            )
        };
        let reply = semantic.inspect_overlay(&req).unwrap();
        let payload = crate::adapter::RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            payload.edits.is_empty() && payload.refusal_reason.is_some(),
            "{text}: {payload:?}"
        );
    }
    semantic.shutdown().unwrap();
}

#[test]
fn repair_generated_inputs_validate_prebound_environment_before_source_files() {
    let ws = Workspace::new("generated");
    let src = ws.0.join("lib.rs");
    fs::write(
        &src,
        "include!(concat!(env!(\"OUT_DIR\"), \"/generated.rs\"));",
    )
    .unwrap();
    let generated = ws.0.join("generated.rs");
    fs::write(&generated, "pub fn value() -> i32 { 9 }").unwrap();
    let mut args = Vec::new();
    let mut env = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    req.env_pairs = list(&["OUT_DIR", ws.path()], &mut env);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let built = client.compile_unit(&req).unwrap();
    assert!(built.success, "{}", built.stderr);
    assert!(built.read_log.is_ordered());
    let mut selected = false;
    let mut observed = false;
    let changed = built.read_log.first_changed(|entry| {
        if entry.key == "OUT_DIR" {
            assert_eq!(
                entry.value_hash,
                Some(SnapshotHash::hash_bytes(ws.path().as_bytes()))
            );
            selected = true;
        } else if Path::new(entry.key) == generated {
            assert!(selected);
            observed = true;
        }
        Some(entry.value_hash)
    });
    assert!(observed && changed.is_none());
    client.shutdown().unwrap();
}
