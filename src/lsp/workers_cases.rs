use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};

use super::WorkerRole;
use super::client_cases::adapter_bin;
use super::protocol::{send, uri};
use super::session::Features;
use super::workers::{Job, Operation, command};
use crate::adapter::WorkspaceTrust;
use crate::syntax::Documents;

const CHILD_FILTER: &str = "lsp::workers_cases::serve_lsp_stdio";
const SYNTAX_QUERIES: &[u64] = &[2];
const SEMANTIC_QUERIES: &[u64] = &[1, 4];

fn spawn_with_busy_retry(command: &mut Command) -> std::io::Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 49 =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

#[test]
fn operation_roles_route_syntax_semantic_and_external_operations() {
    for op in [
        Operation::Symbols,
        Operation::Folding,
        Operation::Selection(vec![0]),
    ] {
        assert_eq!(op.role(), WorkerRole::Syntax);
    }
    for op in [
        Operation::Diagnostic,
        Operation::Tokens,
        Operation::Hints(0, 1),
        Operation::WorkspaceSymbols("main".into()),
        Operation::Definition(0),
        Operation::Hover(0),
        Operation::Completion(0),
        Operation::References {
            offset: 0,
            include_declaration: true,
        },
        Operation::Prepare(0),
        Operation::Rename(0, "renamed".into()),
        Operation::Signature(0),
    ] {
        assert_eq!(op.role(), WorkerRole::Semantic);
    }
    for op in [
        Operation::Format,
        Operation::Check,
        Operation::CodeActions(0, 1),
    ] {
        assert_eq!(op.role(), WorkerRole::External);
    }
}

#[test]
fn external_worker_command_launches_current_executable_with_external_role() {
    let spawned = command(WorkerRole::External).unwrap();
    assert_eq!(
        spawned.get_program(),
        std::env::current_exe().unwrap().as_os_str()
    );
    let args = spawned.get_args().collect::<Vec<_>>();
    assert_eq!(args, [OsStr::new("--worker"), OsStr::new("external")]);
}

const SPAWN_SHARED_CHILD: &str = r#"#!/usr/bin/env python3
import subprocess
import sys
import time

marker = sys.argv[1]
child = subprocess.Popen([
    sys.executable,
    "-c",
    "import sys, time; time.sleep(0.8); open(sys.argv[1], 'w').write('alive')",
    marker,
])
print(child.pid, flush=True)
time.sleep(60)
"#;

fn spawn_shared_child(workspace: &Path, marker: &Path) -> (Child, i32) {
    let script = workspace.join("spawn_shared_child.py");
    std::fs::write(&script, SPAWN_SHARED_CHILD).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = Command::new(&script);
    command.arg(marker).stdout(Stdio::piped()).process_group(0);
    let mut child = spawn_with_busy_retry(&mut command).unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    (child, line.trim().parse().unwrap())
}

#[test]
fn terminating_external_tools_stops_their_children() {
    for op in [Operation::Format, Operation::CodeActions(0, 1)] {
        let mut worker = Command::new("sh")
            .args(["-c", "cat; echo finished"])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = worker.stdin.take().unwrap();
        let mut output = worker.stdout.take().unwrap();
        input.write_all(b"ping").unwrap();
        let mut reply = [0; 4];
        output.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ping");
        op.shutdown().terminate(&mut worker);
        if let Err(err) = input.write_all(b"pong") {
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
        }
        drop(input);
        assert_eq!(output.read(&mut reply).unwrap(), 0, "{op:?} child survived");
    }
}

#[test]
fn external_worker_termination_preserves_shared_processes() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(&workspace).unwrap();
    let marker = workspace.join("alive");
    let (mut external, grandchild) = spawn_shared_child(&workspace, &marker);
    Operation::Check.shutdown().terminate(&mut external);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !marker.is_file() {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        marker.is_file(),
        "external worker termination killed a process sharing its group"
    );
    if let Some(pid) = rustix::process::Pid::from_raw(grandchild) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    let isolated_marker = workspace.join("isolated");
    let (mut isolated, isolated_pid) = spawn_shared_child(&workspace, &isolated_marker);
    Operation::Symbols.shutdown().terminate(&mut isolated);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        !isolated_marker.is_file(),
        "syntax worker termination left its process group alive"
    );
    if let Some(pid) = rustix::process::Pid::from_raw(isolated_pid) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
#[ignore = "helper process spawned by syntax_and_semantic_requests_hit_separate_worker_processes"]
fn serve_lsp_stdio() {
    if std::env::var_os("CRABINARY_TEST_LSP_CHILD").is_some() {
        super::run_lsp_stdio().unwrap();
    }
}

#[test]
fn syntax_and_semantic_requests_hit_separate_worker_processes() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(&workspace).unwrap();
    let source = workspace.join("lib.rs");
    std::fs::write(&source, "fn main() {}\n").unwrap();
    let adapter = workspace.join("fake_adapter.py");
    std::fs::write(&adapter, FAKE_ADAPTER).unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = workspace.join("worker.log");
    let mut lsp = LspChild::spawn(&workspace, &adapter, &log);
    let root = uri(workspace.to_str().unwrap());
    let document = uri(source.to_str().unwrap());
    lsp.initialize(&root, &document, "fn main() {}\n", &json!({}), &json!({}));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
        "params":{"textDocument":{"uri":document}}
    }));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/definition",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":3}}
    }));
    let symbols = lsp.response(2);
    assert!(
        symbols["result"]
            .as_array()
            .is_some_and(sonic_rs::Array::is_empty)
    );
    let definition = lsp.response(3);
    assert!(
        definition["result"]
            .as_array()
            .is_some_and(sonic_rs::Array::is_empty)
    );
    let records = std::fs::read_to_string(&log).unwrap();
    assert_worker_routing(&records, &adapter);
    lsp.finish();
}

fn references(lsp: &mut LspChild, document: &str, id: i64) -> Value {
    lsp.send(&json!({
        "jsonrpc":"2.0","id":id,"method":"textDocument/references",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},
                  "context":{"includeDeclaration":true}}
    }));
    lsp.response(id)
}

fn module_workspace(source: &str) -> (LspChild, String, String) {
    module_workspace_with_edits(source, &json!({"documentChanges":false}))
}

fn module_workspace_with_edits(source: &str, edits: &Value) -> (LspChild, String, String) {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n\
         [features]\ndefault=['active']\nactive=[]\n[workspace]\n",
    )
    .unwrap();
    let file = workspace.join("src/lib.rs");
    let module = workspace.join("src/child.rs");
    std::fs::write(&file, source).unwrap();
    std::fs::write(&module, "pub fn caller() { super::target(); }\n").unwrap();
    let document = uri(file.to_str().unwrap());
    let child = uri(module.to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    let reply = lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        source,
        &json!({"textDocument":{"diagnostic":{}},"workspace":{"workspaceEdit":edits}}),
        &json!({}),
    );
    if edits["documentChanges"].as_bool() == Some(true) {
        assert_eq!(
            reply["result"]["capabilities"]["renameProvider"],
            json!({"prepareProvider":true})
        );
    }
    (lsp, document, child)
}

#[test]
fn selections_include_the_exact_declaration_before_its_enclosing_item() {
    let (mut lsp, document, _) = module_workspace("pub fn target() {}\nmod child;\n");
    lsp.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/selectionRange",
        "params":{"textDocument":{"uri":document},
                  "positions":[{"line":0,"character":8},{"line":1,"character":5}]}
    }));
    let reply = lsp.response(2);
    let selections = reply["result"].as_array().unwrap();
    for (item, (line, start, end)) in selections.iter().zip([(0, 7, 13), (1, 4, 9)]) {
        assert_eq!(
            item["range"],
            json!({"start":{"line":line,"character":start},"end":{"line":line,"character":end}})
        );
        assert_eq!(
            item["parent"]["range"]["start"]["character"].as_u64(),
            Some(0)
        );
    }
    assert_eq!(selections.len(), 2);
    lsp.finish();
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn trusted_package(source: &str, settings: &str) -> TestResult<(LspChild, String)> {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src"))?;
    std::fs::write(
        workspace.join("Cargo.toml"),
        format!(
            "[package]\nname='probe'\nversion='3.4.5'\nedition='2024'\n[workspace]\n{settings}"
        ),
    )?;
    let file = workspace.join("src/lib.rs");
    std::fs::write(&file, source)?;
    let document = uri(file.to_str().ok_or("test path is not UTF-8")?);
    let adapter = adapter_bin();
    let cli = std::env::var_os("CRABINARY_BIN")
        .map_or_else(|| adapter.with_file_name("crabinary"), PathBuf::from);
    let mut command = Command::new(cli);
    command
        .current_dir(&workspace)
        .arg("lsp")
        .env("CRABINARY_ADAPTER_BIN", adapter)
        .env_remove("CARGO_PKG_VERSION")
        .env_remove("EDITOR_FIXTURE_VALUE")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    let mut lsp = LspChild::start(&workspace, command);
    lsp.initialize_client(
        &uri(workspace.to_str().ok_or("test root is not UTF-8")?),
        &document,
        source,
        &json!({
            "textDocument":{"diagnostic":{},"codeAction":{
                "codeActionLiteralSupport":{"codeActionKind":{"valueSet":["quickfix"]}}
            }},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    Ok((lsp, document))
}

fn pull(lsp: &mut LspChild, document: &str, id: i64) -> Value {
    lsp.send(&json!({
        "jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":document}}
    }));
    lsp.response(id)
}

#[test]
fn diagnostics_enforce_package_lints_and_declared_cfg_names() -> TestResult {
    let (mut lsp, document) = trusted_package(
        "#[allow(unsafe_code)] pub fn f() {}\n#[cfg(local)] pub fn valid() {}\n#[cfg(typo)] pub fn bad() {}\n",
        "[lints.rust]\nunsafe_code='forbid'\nunexpected_cfgs={level='deny',check-cfg=['cfg(local)']}\n",
    )?;
    let reply = pull(&mut lsp, &document, 2);
    let items = reply["result"]["items"]
        .as_array()
        .ok_or("no diagnostics")?;
    let mut errors: Vec<_> = items
        .iter()
        .filter(|item| item["severity"].as_u64() == Some(1))
        .map(|item| item["range"]["start"]["line"].as_u64())
        .collect();
    errors.sort_unstable();
    assert_eq!(errors, [Some(0), Some(2)], "{reply}");
    lsp.finish();
    Ok(())
}

#[test]
fn diagnostics_refresh_the_effective_compiler_environment() -> TestResult {
    let (mut lsp, document) = trusted_package(
        "pub const VERSION: [(); 5] = [(); env!(\"CARGO_PKG_VERSION\").len()];\n\
         pub const VALUE: [(); 3] = [(); env!(\"EDITOR_FIXTURE_VALUE\").len()];\n",
        "",
    )?;
    std::fs::create_dir(lsp.workspace.join(".cargo"))?;
    let config = lsp.workspace.join(".cargo/config.toml");
    std::fs::write(&config, "[env]\nEDITOR_FIXTURE_VALUE='a=b'\n")?;
    let initial = pull(&mut lsp, &document, 2);
    assert_eq!(initial["result"]["items"], json!([]), "{initial}");
    std::fs::write(config, "[env]\nEDITOR_FIXTURE_VALUE='changed'\n")?;
    let changed = pull(&mut lsp, &document, 3);
    assert_ne!(initial["result"]["resultId"], changed["result"]["resultId"]);
    assert_eq!(
        changed["result"]["items"][0]["code"],
        json!("E0308"),
        "{changed}"
    );
    lsp.finish();
    Ok(())
}

#[test]
fn actions_obey_lint_levels_and_the_package_environment() -> TestResult {
    let (mut lsp, document) = trusted_package(
        "pub fn f() { let mut version = env!(\"CARGO_PKG_VERSION\"); assert_eq!(version, \"3.4.5\"); }\n",
        "[lints.rust]\nunused_mut='allow'\n",
    )?;
    let actions = |lsp: &mut LspChild, id: i64| {
        lsp.send(&json!({
            "jsonrpc":"2.0","id":id,"method":"textDocument/codeAction",
            "params":{"textDocument":{"uri":document},"context":{"diagnostics":[]},
                      "range":{"start":{"line":0,"character":17},"end":{"line":0,"character":20}}}
        }));
        lsp.response(id)
    };
    let allowed = actions(&mut lsp, 2);
    assert_eq!(allowed["result"], json!([]), "{allowed}");
    std::fs::write(
        lsp.workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='3.4.5'\nedition='2024'\n[workspace]\n[lints.rust]\nunused_mut='warn'\n",
    )?;
    let warned = actions(&mut lsp, 3);
    let edit = &warned["result"][0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"], json!(""), "{warned}");
    assert_eq!(edit["range"]["start"]["character"], json!(17));
    assert_eq!(edit["range"]["end"]["character"], json!(21));
    lsp.finish();
    Ok(())
}

#[test]
fn interactive_depth_limits_refuse_deep_syntax_and_raised_macro_recursion() -> TestResult {
    let blocks = format!("pub fn f() {}{}\n", "{".repeat(129), "}".repeat(129));
    let (mut lsp, document) = trusted_package(&blocks, "")?;
    lsp.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
        "params":{"textDocument":{"uri":document}}
    }));
    let symbols = lsp.response(2);
    assert_eq!(
        symbols["error"]["code"].as_i64(),
        Some(-32_803),
        "{symbols}"
    );
    let recursive = format!(
        "#![recursion_limit=\"512\"]\nmacro_rules! nest {{ () => {{}}; (x $($x:tt)*) => {{ nest!($($x)*); }}; }}\nnest!({});\n",
        "x ".repeat(140)
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didChange",
        "params":{"textDocument":{"uri":document,"version":2},"contentChanges":[{"text":recursive}]}
    }));
    let refused = pull(&mut lsp, &document, 3);
    assert_eq!(
        refused["error"]["code"].as_i64(),
        Some(-32_803),
        "{refused}"
    );
    lsp.finish();
    Ok(())
}

fn checked_server(workspace: &Path) -> LspChild {
    let target = workspace.join("target");
    let adapter = adapter_bin();
    let cli = std::env::var_os("CRABINARY_BIN")
        .map_or_else(|| adapter.with_file_name("crabinary"), PathBuf::from);
    let command = || {
        let mut command = Command::new(&cli);
        command
            .current_dir(workspace)
            .env("CRABINARY_ADAPTER_BIN", &adapter)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_STORE_DIR", target.join("store"))
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_BUILD_BUILD_DIR", &target)
            .env("CARGO_NET_OFFLINE", "true");
        command
    };
    assert!(
        command()
            .args(["check", "--locked", "--offline"])
            .status()
            .unwrap()
            .success()
    );
    let mut server = command();
    server.arg("lsp");
    LspChild::start(workspace, server)
}

#[test]
fn references_include_only_resolved_binary_uses_across_harnesses() {
    let workspace = workspace_dir();
    let source = "pub fn answer() -> i32 { 42 }\n";
    let library = workspace.join("src/lib.rs");
    let binary = workspace.join("src/main.rs");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(&library, source).unwrap();
    std::fs::write(
        &binary,
        "fn answer() -> i32 { 0 }\nfn main() { println!(\"{} {}\", answer(), probe::answer()); }\n",
    )
    .unwrap();
    let mut lsp = checked_server(&workspace);
    let document = uri(library.to_str().unwrap());
    lsp.initialize(
        &uri(workspace.to_str().unwrap()),
        &document,
        source,
        &json!({}),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    let reply = references(&mut lsp, &document, 2);
    assert!(reply["result"].is_array(), "{reply}");
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 2, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    assert_eq!(sites[1]["uri"], json!(uri(binary.to_str().unwrap())));
    assert_eq!(sites[1]["range"]["start"], json!({"line":1,"character":47}));
    lsp.finish();
}

#[test]
fn references_cover_normal_and_test_only_uses_once() {
    let source = "pub fn target() {}\n#[cfg(not(test))] mod child;\n#[cfg(test)] mod harness;\n";
    let (mut lsp, document, child) =
        module_workspace_with_edits(source, &json!({"documentChanges":true}));
    let harness = lsp.workspace.join("src/harness.rs");
    std::fs::write(&harness, "pub fn test_call() { super::target(); }\n").unwrap();
    let harness = uri(harness.to_str().unwrap());
    let reply = references(&mut lsp, &document, 2);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 3, "{reply}");
    for (file, character) in [(&document, 7), (&child, 25), (&harness, 28)] {
        assert!(
            sites.iter().any(|site| {
                site["uri"].as_str() == Some(file.as_str())
                    && site["range"]["start"] == json!({"line":0,"character":character})
            }),
            "{reply}"
        );
    }
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"changed"}
    }));
    let rename = lsp.response(3);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    lsp.finish();
}

#[test]
fn references_include_default_feature_gated_child_uses() {
    let source = "pub fn target() {}\n#[cfg(feature=\"active\")] mod child;\n";
    let (mut lsp, document, child) = module_workspace(source);
    let reply = references(&mut lsp, &document, 2);
    assert!(reply["result"].as_array().unwrap().iter().any(|location| {
        location["uri"].as_str() == Some(child.as_str())
            && location["range"]["start"]["character"].as_u64() == Some(25)
    }));
    lsp.finish();
}

#[test]
fn references_and_rename_refuse_an_unwritten_auto_discovered_target() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    let file = workspace.join("src/lib.rs");
    std::fs::write(&file, "pub fn old() {}\n").unwrap();
    let document = uri(file.to_str().unwrap());
    let binary_file = workspace.join("src/main.rs");
    let binary = uri(binary_file.to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":binary,"languageId":"rust","version":1,
                  "text":"fn main() { probe::old(); }\n"}}
    }));
    let rejected = references(&mut lsp, &document, 2);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":binary}}
    }));
    let reply = references(&mut lsp, &document, 4);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_refuse_a_symlinked_tests_target_unsaved_saved_and_closed() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("cases")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::os::unix::fs::symlink(workspace.join("cases"), workspace.join("tests")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let caller = uri(workspace.join("tests/caller.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":caller,"languageId":"rust","version":1,
                  "text":"fn call() { probe::old(); }\n"}}
    }));
    let rejected = references(&mut lsp, &document, 2);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    std::fs::write(
        workspace.join("cases/caller.rs"),
        "fn call() { probe::old(); }\n",
    )
    .unwrap();
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didSave",
        "params":{"textDocument":{"uri":caller},
                  "text":"fn call() { probe::old(); }\n"}
    }));
    let rejected = references(&mut lsp, &document, 3);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":4,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(4);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":caller}}
    }));
    let rejected = references(&mut lsp, &document, 5);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.finish();
}

#[test]
fn references_and_rename_ignore_an_unsaved_file_when_autotests_are_disabled() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("tests")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\nautotests=false\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let scratch = uri(workspace.join("tests/scratch.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":scratch,"languageId":"rust","version":1,
                  "text":"fn call() { probe::old(); }\n"}}
    }));
    let reply = references(&mut lsp, &document, 2);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_ignore_unrelated_scratch_but_refuse_a_declared_test_when_autotests_are_disabled()
 {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("tests")).unwrap();
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\nautotests=false\n[workspace]\n\n[[test]]\nname='declared'\ntest=false\n";
    std::fs::write(workspace.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::fs::write(
        workspace.join("tests/declared.rs"),
        "fn call() { probe::old(); }\n",
    )
    .unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let scratch = uri(workspace.join("tests/scratch.rs").to_str().unwrap());
    let declared = uri(workspace.join("tests/declared.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":scratch,"languageId":"rust","version":1,
                  "text":"fn call() { probe::old(); }\n"}}
    }));
    let reply = references(&mut lsp, &document, 2);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    std::fs::remove_file(workspace.join("tests/declared.rs")).unwrap();
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":declared,"languageId":"rust","version":1,
                  "text":"fn call() { probe::old(); }\n"}}
    }));
    let rejected = references(&mut lsp, &document, 4);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":declared}}
    }));
    std::fs::write(
        workspace.join("tests/declared.rs"),
        "fn call() { probe::old(); }\n",
    )
    .unwrap();
    let reply = references(&mut lsp, &document, 5);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_refuse_saved_symlinked_tests_src_main_caller() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("cases/src")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::fs::write(
        workspace.join("cases/src/main.rs"),
        "fn main() { probe::old(); }\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(workspace.join("cases"), workspace.join("tests")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    let rejected = references(&mut lsp, &document, 2);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    std::fs::remove_file(workspace.join("tests")).unwrap();
    let reply = references(&mut lsp, &document, 4);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":5,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(5);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_ignore_saved_symlinked_tests_src_main_caller_when_autotests_are_disabled()
{
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("cases/src")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\nautotests=false\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::fs::write(
        workspace.join("cases/src/main.rs"),
        "fn main() { probe::old(); }\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(workspace.join("cases"), workspace.join("tests")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    let reply = references(&mut lsp, &document, 2);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_refuse_relative_bin_target_when_package_root_is_named_tests() {
    let workspace = workspace_dir().join("tests");
    std::fs::create_dir_all(workspace.join("code")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\nautobins=true\n[lib]\npath='lib.rs'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("lib.rs"), "pub fn old() {}\n").unwrap();
    std::fs::write(
        workspace.join("code/main.rs"),
        "fn main() { probe::old(); }\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(workspace.join("code"), workspace.join("src")).unwrap();
    let document = uri(workspace.join("lib.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    let rejected = references(&mut lsp, &document, 2);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    std::fs::remove_file(workspace.join("src")).unwrap();
    let reply = references(&mut lsp, &document, 4);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":5,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(5);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_refuse_unsaved_caller_via_symlinked_tests_cli() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("cases")).unwrap();
    std::fs::create_dir_all(workspace.join("tests")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::os::unix::fs::symlink("../cases", workspace.join("tests/cli")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let caller = uri(workspace.join("cases/main.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":caller,"languageId":"rust","version":1,
                  "text":"fn main() { probe::old(); }\n"}}
    }));
    let rejected = references(&mut lsp, &document, 2);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":caller}}
    }));
    let reply = references(&mut lsp, &document, 4);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":5,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(5);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_ignore_unsaved_caller_via_symlinked_tests_cli_when_autotests_are_disabled()
{
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("cases")).unwrap();
    std::fs::create_dir_all(workspace.join("tests")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\nautotests=false\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::os::unix::fs::symlink("../cases", workspace.join("tests/cli")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let caller = uri(workspace.join("cases/main.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":caller,"languageId":"rust","version":1,
                  "text":"fn main() { probe::old(); }\n"}}
    }));
    let reply = references(&mut lsp, &document, 2);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

fn assert_references_include_or_reject(reply: &Value, callers: &[&str], declaration: &str) {
    if reply["error"]["code"].as_i64() == Some(-32_803) {
        assert!(reply.get("result").is_none(), "{reply}");
        return;
    }
    let sites = reply["result"].as_array().unwrap();
    assert!(
        sites
            .iter()
            .any(|site| site["uri"].as_str() == Some(declaration)),
        "{reply}"
    );
    assert!(
        sites.iter().any(|site| {
            callers
                .iter()
                .any(|caller| site["uri"].as_str() == Some(*caller))
        }),
        "{reply}"
    );
}

fn assert_rename_include_or_reject(reply: &Value, callers: &[&str], declaration: &str) {
    if reply["error"]["code"].as_i64() == Some(-32_803) {
        assert!(reply.get("result").is_none(), "{reply}");
        return;
    }
    let changes = reply["result"]["documentChanges"].as_array().unwrap();
    assert!(
        changes
            .iter()
            .any(|change| change["textDocument"]["uri"].as_str() == Some(declaration)),
        "{reply}"
    );
    assert!(
        changes.iter().any(|change| {
            callers
                .iter()
                .any(|caller| change["textDocument"]["uri"].as_str() == Some(*caller))
        }),
        "{reply}"
    );
}

#[test]
fn references_and_rename_do_not_silently_omit_enabled_dangling_tests_overlay_caller() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("cases")).unwrap();
    std::fs::create_dir_all(workspace.join("tests")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::os::unix::fs::symlink("../cases/build.rs", workspace.join("tests/use.rs")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let caller = uri(workspace.join("cases/build.rs").to_str().unwrap());
    let logical = uri(workspace.join("tests/use.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&workspace, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":caller,"languageId":"rust","version":1,
                  "text":"fn call() { probe::old(); }\n"}}
    }));
    let reply = references(&mut lsp, &document, 2);
    assert_references_include_or_reject(&reply, &[caller.as_str(), logical.as_str()], &document);
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert_rename_include_or_reject(&rename, &[caller.as_str(), logical.as_str()], &document);
    std::fs::remove_file(workspace.join("tests/use.rs")).unwrap();
    let reply = references(&mut lsp, &document, 4);
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":5,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(5);
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

fn symlinked_build_script_workspace(build: &str) -> (LspChild, String) {
    let base = workspace_dir();
    let workspace = base.join("pkg");
    let external = base.join("external");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        format!("[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n{build}[workspace]\n"),
    )
    .unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "pub fn old() {}\n").unwrap();
    std::fs::write(external.join("build.rs"), "fn main() { probe::old(); }\n").unwrap();
    std::os::unix::fs::symlink(external.join("build.rs"), workspace.join("build.rs")).unwrap();
    let document = uri(workspace.join("src/lib.rs").to_str().unwrap());
    let adapter = adapter_bin();
    let mut lsp = LspChild::spawn(&base, &adapter, &workspace.join("worker.log"));
    lsp.initialize_client(
        &uri(workspace.to_str().unwrap()),
        &document,
        "pub fn old() {}\n",
        &json!({
            "textDocument":{"diagnostic":{}},
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    (lsp, document)
}

#[test]
fn references_and_rename_ignore_symlinked_external_build_script_when_build_is_disabled() {
    let (mut lsp, document) = symlinked_build_script_workspace("build=false\n");
    let reply = references(&mut lsp, &document, 2);
    assert!(reply.get("error").is_none(), "{reply}");
    let sites = reply["result"].as_array().unwrap();
    assert_eq!(sites.len(), 1, "{reply}");
    assert_eq!(sites[0]["uri"], json!(document));
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert!(rename.get("error").is_none(), "{rename}");
    let changes = rename["result"]["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{rename}");
    assert_eq!(changes[0]["textDocument"]["uri"], json!(document));
    lsp.finish();
}

#[test]
fn references_and_rename_refuse_symlinked_external_build_script_when_build_is_enabled() {
    let (mut lsp, document) = symlinked_build_script_workspace("");
    let rejected = references(&mut lsp, &document, 2);
    assert_eq!(
        rejected["error"]["code"].as_i64(),
        Some(-32_803),
        "{rejected}"
    );
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{"textDocument":{"uri":document},"position":{"line":0,"character":8},"newName":"new"}
    }));
    let rename = lsp.response(3);
    assert_eq!(rename["error"]["code"].as_i64(), Some(-32_803), "{rename}");
    assert!(rename.get("result").is_none());
    lsp.finish();
}

#[test]
fn diagnostics_reject_unsaved_dependency_metadata() {
    let workspace = workspace_dir();
    let library = workspace.join("dep/src/lib.rs");
    let binary = workspace.join("src/main.rs");
    let source = "fn main() { let _: u32 = dep::value(); }\n";
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("dep/src")).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n\
         [dependencies]\ndep={path='dep'}\n[workspace]\nmembers=['dep']\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("dep/Cargo.toml"),
        "[package]\nname='dep'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = \"dep\"\nversion = \"0.1.0\"\n\
         [[package]]\nname = \"probe\"\nversion = \"0.1.0\"\ndependencies = [\"dep\"]\n",
    )
    .unwrap();
    std::fs::write(&library, "pub fn value() -> u32 { 1 }\n").unwrap();
    std::fs::write(&binary, source).unwrap();
    let mut lsp = checked_server(&workspace);
    let document = uri(binary.to_str().unwrap());
    let dependency = uri(library.to_str().unwrap());
    lsp.initialize(
        &uri(workspace.to_str().unwrap()),
        &document,
        source,
        &json!({"diagnostic":{}}),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    let diagnostics = |lsp: &mut LspChild, id: i64| {
        lsp.send(&json!({
            "jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic",
            "params":{"textDocument":{"uri":document}}
        }));
        lsp.response(id)
    };
    assert!(diagnostics(&mut lsp, 2)["result"]["items"].is_array());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":dependency,"languageId":"rust","version":1,
                  "text":"pub fn value() -> bool { true }\n"}}
    }));
    let stale = diagnostics(&mut lsp, 3);
    assert_eq!(stale["error"]["code"].as_i64(), Some(-32_803), "{stale}");
    assert!(stale.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":dependency}}
    }));
    assert!(diagnostics(&mut lsp, 4)["result"]["items"].is_array());
    lsp.finish();
}

#[test]
fn formatting_uses_package_edition_and_recovers_after_config_repair() {
    let workspace = workspace_dir();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    let file = workspace.join("src/lib.rs");
    let config = workspace.join("rustfmt.toml");
    let source = "pub fn gen( ) { }\n";
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(&file, source).unwrap();
    std::fs::write(&config, "max_width = [\n").unwrap();
    let cli = std::env::var_os("CRABINARY_BIN")
        .map_or_else(|| adapter_bin().with_file_name("crabinary"), PathBuf::from);
    let mut server = Command::new(cli);
    server.current_dir(&workspace).arg("lsp");
    let mut lsp = LspChild::start(&workspace, server);
    let document = uri(file.to_str().unwrap());
    lsp.initialize(
        &uri(workspace.to_str().unwrap()),
        &document,
        source,
        &json!({"diagnostic":{}}),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    let format = |lsp: &mut LspChild, id: i64| {
        lsp.send(&json!({
            "jsonrpc":"2.0","id":id,"method":"textDocument/formatting",
            "params":{"textDocument":{"uri":document},"options":{"tabSize":4,"insertSpaces":true}}
        }));
        lsp.response(id)
    };
    for id in 2..=4 {
        assert_eq!(
            format(&mut lsp, id)["error"]["code"].as_i64(),
            Some(-32_803)
        );
    }
    std::fs::write(config, "max_width = 100\n").unwrap();
    let reply = format(&mut lsp, 5);
    assert_eq!(
        reply["result"][0]["newText"],
        json!("pub fn gen() {}\n"),
        "{reply}"
    );
    lsp.finish();
}

#[test]
fn parent_references_require_full_resync_after_rejected_child_edit() {
    let (mut lsp, document, child) = module_workspace("pub fn target() {}\nmod child;\n");
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":child,"languageId":"rust","version":1,
                  "text":"pub fn caller() { super::target(); }\n"}}
    }));
    let initial = references(&mut lsp, &document, 2);
    assert!(
        initial["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|location| {
                location["uri"].as_str() == Some(child.as_str())
                    && location["range"]["start"]["character"].as_u64() == Some(25)
            })
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didChange",
        "params":{"textDocument":{"uri":child,"version":2},"contentChanges":[{
            "range":{"start":{"line":0,"character":18},"end":{"line":0,"character":0}},
            "text":""
        }]}
    }));
    let rejected = references(&mut lsp, &document, 3);
    assert_eq!(rejected["error"]["code"].as_i64(), Some(-32_803));
    assert!(rejected.get("result").is_none());
    lsp.send(&json!({
        "jsonrpc":"2.0","id":6,"method":"textDocument/selectionRange",
        "params":{"textDocument":{"uri":document},"positions":[{"line":0,"character":8}]}
    }));
    let syntax = lsp.response(6);
    assert_eq!(
        syntax["result"][0]["range"],
        json!({"start":{"line":0,"character":7},"end":{"line":0,"character":13}})
    );
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didChange",
        "params":{"textDocument":{"uri":child,"version":3},
                  "contentChanges":[{"text":"pub fn caller() {}\n"}]}
    }));
    let refreshed = references(&mut lsp, &document, 5);
    let locations = refreshed["result"].as_array().unwrap();
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0]["uri"].as_str(), Some(document.as_str()));
    assert_eq!(
        locations[0]["range"]["start"]["character"].as_u64(),
        Some(7)
    );
    lsp.finish();
}

#[test]
fn closing_an_overlay_after_rejected_references_restores_disk_uses() {
    let (mut lsp, document, child) = module_workspace("pub fn target() {}\nmod child;\n");
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didOpen",
        "params":{"textDocument":{"uri":child,"languageId":"rust","version":1,
                  "text":"pub fn caller() { let _: bool = 7; }\n"}}
    }));
    assert!(references(&mut lsp, &child, 2)["error"].is_object());
    lsp.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":child}}
    }));
    let reply = references(&mut lsp, &document, 3);
    assert!(
        reply["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|location| { location["uri"].as_str() == Some(child.as_str()) })
    );
    lsp.finish();
}

#[test]
fn semantic_failure_isolation_expires_when_a_closed_module_changes() {
    let root = workspace_dir();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let module = root.join("src/child.rs");
    std::fs::write(&module, "pub fn broken() { missing(); }\n").unwrap();
    let file = root.join("src/lib.rs").to_str().unwrap().to_owned();
    let mut docs = Documents::default();
    docs.open(file.clone(), 1, "pub fn target() {}\nmod child;\n".into())
        .unwrap();
    let job = Job {
        id: super::lifecycle::Id::Number(1),
        seq: 1,
        path: file,
        op: Operation::Hover(8),
        settings: std::sync::Arc::new(super::session::Settings {
            root: root.to_str().unwrap().to_owned(),
            trust: WorkspaceTrust::Untrusted,
            check_on_save: false,
            pull: true,
            versioned_edits: false,
            features: Features::default(),
        }),
        snapshot: docs.open,
        revision: 0,
        submitted: Instant::now(),
    };
    let previous = job.failure_key();
    assert_eq!(previous, job.failure_key());
    std::fs::write(module, "pub fn fixed() {}\n").unwrap();
    assert_ne!(previous, job.failure_key());
    std::fs::remove_dir_all(root).unwrap();
}

fn workspace_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "crabinary-lsp-workers-{}-{nanos}",
        std::process::id()
    ))
}

type StartRecord = (String, u64, Vec<String>);

fn assert_worker_routing(log: &str, adapter: &Path) {
    let adapter = adapter.to_str().unwrap();
    let (starts, inspections) = parse_worker_log(log);
    let syntax = worker_pid(&starts, "syntax", adapter);
    let semantic = worker_pid(&starts, "semantic", adapter);
    assert_ne!(syntax, semantic);
    for (role, pid, query) in &inspections {
        let (expected_pid, allowed) = match role.as_str() {
            "syntax" => (syntax, SYNTAX_QUERIES),
            "semantic" => (semantic, SEMANTIC_QUERIES),
            other => panic!("unexpected worker role {other}"),
        };
        assert_eq!(*pid, expected_pid);
        assert!(
            allowed.contains(query),
            "{role} worker received query {query}"
        );
    }
    assert!(inspections.contains(&("syntax".to_owned(), syntax, 2)));
    assert!(inspections.contains(&("semantic".to_owned(), semantic, 4)));
}

fn parse_worker_log(log: &str) -> (Vec<StartRecord>, Vec<(String, u64, u64)>) {
    let mut starts = Vec::new();
    let mut inspections = Vec::new();
    for line in log.lines() {
        let record: Value = sonic_rs::from_str(line).unwrap();
        let role = record["role"].as_str().unwrap().to_owned();
        let pid = record["pid"].as_u64().unwrap();
        if record["event"].as_str() == Some("start") {
            let args = record["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap().to_owned())
                .collect();
            starts.push((role, pid, args));
        } else if record["event"].as_str() == Some("inspect") {
            inspections.push((role, pid, record["query"].as_u64().unwrap()));
        }
    }
    (starts, inspections)
}

fn worker_pid(starts: &[StartRecord], role: &str, adapter: &str) -> u64 {
    let (_, pid, args) = starts
        .iter()
        .find(|(name, _, _)| name == role)
        .unwrap_or_else(|| panic!("no {role} worker started"));
    assert_eq!(
        args,
        &[adapter.to_owned(), "--worker".to_owned(), role.to_owned()]
    );
    *pid
}

struct LspChild {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Vec<u8>>,
    pending: Vec<Value>,
    reader: Option<JoinHandle<()>>,
    workspace: PathBuf,
}

impl LspChild {
    fn spawn(workspace: &Path, adapter: &Path, log: &Path) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "--ignored", CHILD_FILTER])
            .env("CRABINARY_TEST_LSP_CHILD", "1")
            .env("CRABINARY_ADAPTER_BIN", adapter)
            .env("CRABINARY_FAKE_ADAPTER_LOG", log);
        Self::start(workspace, command)
    }

    fn start(workspace: &Path, mut command: Command) -> Self {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = spawn_with_busy_retry(&mut command).unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, messages) = channel();
        let reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(body) = read_child_frame(&mut reader) {
                if sender.send(body).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            messages,
            pending: Vec::new(),
            reader: Some(reader),
            workspace: workspace.to_owned(),
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        send(stdin, message).unwrap();
    }

    fn next_message(&mut self) -> Value {
        let body = self.messages.recv_timeout(Duration::from_secs(20)).unwrap();
        sonic_rs::from_slice(&body).unwrap()
    }

    fn response(&mut self, id: i64) -> Value {
        if let Some(index) = self
            .pending
            .iter()
            .position(|message| message["id"].as_i64() == Some(id))
        {
            return self.pending.remove(index);
        }
        loop {
            let message = self.next_message();
            if message["id"].as_i64() == Some(id) {
                return message;
            }
            self.pending.push(message);
        }
    }

    fn initialize(
        &mut self,
        root: &str,
        document: &str,
        source: &str,
        capabilities: &Value,
        options: &Value,
    ) {
        self.initialize_client(
            root,
            document,
            source,
            &json!({
                "textDocument":capabilities,
                "workspace":{"workspaceEdit":{"documentChanges":false}}
            }),
            options,
        );
    }

    fn initialize_client(
        &mut self,
        root: &str,
        document: &str,
        source: &str,
        capabilities: &Value,
        options: &Value,
    ) -> Value {
        self.send(&json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{
                "processId":null,
                "rootUri":root,
                "initializationOptions":options,
                "capabilities":capabilities
            }
        }));
        let reply = self.response(1);
        assert_eq!(
            reply["result"]["capabilities"]["documentSymbolProvider"].as_bool(),
            Some(true)
        );
        self.send(&json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        self.send(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{
                "uri":document,"languageId":"rust","version":1,"text":source
            }}
        }));
        reply
    }

    fn finish(&mut self) {
        self.send(&json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}));
        let reply = self.response(4);
        assert!(reply["result"].is_null());
        self.send(&json!({"jsonrpc":"2.0","method":"exit"}));
        drop(self.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for LspChild {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let _ = std::fs::remove_dir_all(&self.workspace);
    }
}

fn read_child_frame(reader: &mut BufReader<ChildStdout>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let length = loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            return None;
        }
        let text = String::from_utf8_lossy(&line);
        if let Some(offset) = text.find("Content-Length:") {
            break text
                .get(offset + "Content-Length:".len()..)?
                .trim()
                .parse::<usize>()
                .ok()?;
        }
    };
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            return None;
        }
        if line.as_slice() == b"\r\n" || line.as_slice() == b"\n" {
            break;
        }
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).ok()?;
    Some(body)
}

const FAKE_ADAPTER: &str = r#"#!/usr/bin/env python3
import json
import os
import struct
import sys

role = sys.argv[2] if len(sys.argv) > 2 and sys.argv[1] == "--worker" else "unknown"
log_path = os.environ.get("CRABINARY_FAKE_ADAPTER_LOG", "")
log_file = open(log_path, "a", encoding="utf-8") if log_path else None
pid = os.getpid()


def record(event, query=None):
    if log_file is None:
        return
    entry = {"event": event, "role": role, "pid": pid, "query": query, "args": list(sys.argv)}
    log_file.write(json.dumps(entry, sort_keys=True) + "\n")
    log_file.flush()


def read_exact(size):
    data = b""
    while len(data) < size:
        chunk = sys.stdin.buffer.read(size - len(data))
        if not chunk:
            return None
        data += chunk
    return data


def send(payload):
    out = sys.stdout.buffer
    out.write(struct.pack("<I", len(payload)))
    out.write(payload)
    out.flush()


def take_u32(data, pos):
    value = struct.unpack_from("<I", data, pos)[0]
    return value, pos + 4


def take_u64(data, pos):
    value = struct.unpack_from("<Q", data, pos)[0]
    return value, pos + 8


def take_str(data, pos):
    size, pos = take_u32(data, pos)
    return data[pos:pos + size].decode("utf-8"), pos + size


record("start")

while True:
    header = read_exact(4)
    if header is None:
        break
    frame = read_exact(struct.unpack("<I", header)[0])
    if frame is None:
        break
    tag = frame[0]
    if tag == 5:
        session_id, pos = take_u64(frame, 1)
        generation, _ = take_u64(frame, pos)
        record("sync")
        send(struct.pack("<BQQ", 5, session_id, generation))
    elif tag == 6:
        session_id, _ = take_u64(frame, 1)
        record("close")
        send(struct.pack("<BQQ", 5, session_id, 0))
    elif tag == 0:
        nonce = struct.unpack_from("<Q", frame, 1)[0]
        send(struct.pack("<BQ", 0, nonce))
    elif tag == 4:
        break
    elif tag == 2:
        pos = 1
        _, pos = take_u64(frame, pos)
        request_id, pos = take_u64(frame, pos)
        generation, pos = take_u64(frame, pos)
        pos += 64
        _, pos = take_str(frame, pos)
        pos += 4
        _, pos = take_str(frame, pos)
        _, pos = take_str(frame, pos)
        pos += 1
        _, pos = take_u32(frame, pos)
        args_len, pos = take_u32(frame, pos)
        pos += args_len
        query = frame[pos]
        record("inspect", query)
        send(struct.pack("<BQQBI", 2, request_id, generation, 1, 0) + struct.pack("<II", 4, 0))
    else:
        record("unknown", tag)
        sys.exit(2)
"#;
