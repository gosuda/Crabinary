use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};

use super::protocol::{send, uri};

const BROKEN_SOURCE: &str = "fn main() {\n    let x = ;\n}\n";

const OVERLAY_SOURCE: &str = "// client overlay\nfn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\nfn main() {\n    let total = add(2, 3);\n    let _ = total;\n}\n";

const ERROR_SOURCE: &str = "fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\nfn main() {\n    let total = add(2, 3);\n    let _ = total + missing;\n}\n";

struct ClientWorkspace(PathBuf);

impl ClientWorkspace {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "crabinary-client-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(path.join("src")).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn root(&self) -> &Path {
        &self.0
    }

    fn root_uri(&self) -> String {
        uri(self.0.to_str().unwrap())
    }

    fn path(&self, relative: &str) -> String {
        self.0.join(relative).to_str().unwrap().to_owned()
    }

    fn write(&self, relative: &str, text: &str) -> String {
        let path = self.0.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for ClientWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn explicit_binary(key: &str) -> Option<PathBuf> {
    let value = std::env::var_os(key)?;
    let path = Path::new(&value);
    path.is_file().then(|| std::path::absolute(path).unwrap())
}

fn crabinary_bin() -> PathBuf {
    if let Some(bin) = explicit_binary("CRABINARY_BIN") {
        return bin;
    }
    let mut candidates = Vec::new();
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        let target_dir = PathBuf::from(target_dir);
        candidates.push(target_dir.join("debug/crabinary"));
        candidates.push(target_dir.join("release/crabinary"));
    }
    for ancestor in std::env::current_exe()
        .unwrap()
        .ancestors()
        .skip(1)
        .take(10)
    {
        candidates.push(ancestor.join("debug/crabinary"));
        candidates.push(ancestor.join("release/crabinary"));
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    panic!(
        "crabinary binary not found; checked {} candidate(s): {}; build workspace bins first",
        candidates.len(),
        candidates
            .iter()
            .map(|candidate| candidate.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

pub(super) fn adapter_bin() -> PathBuf {
    if let Some(adapter) = explicit_binary("CRABINARY_ADAPTER_BIN") {
        return adapter;
    }
    let bin = crabinary_bin();
    let adapter = bin.parent().unwrap().join("crabinary-rustc-1-100");
    assert!(
        adapter.is_file(),
        "adapter binary missing at {}; build workspace bins first",
        adapter.display()
    );
    adapter
}

fn range(start_line: u64, start_char: u64, end_line: u64, end_char: u64) -> Value {
    json!({
        "start":{"line":start_line,"character":start_char},
        "end":{"line":end_line,"character":end_char}
    })
}

struct LspClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: Option<ChildStderr>,
    messages: Receiver<Vec<u8>>,
    pending: Vec<Value>,
    reader: Option<JoinHandle<()>>,
}

impl LspClient {
    fn spawn(workspace: &ClientWorkspace, adapter: Option<&Path>, envs: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(crabinary_bin());
        command
            .arg("lsp")
            .current_dir(workspace.root())
            .env_remove("CRABINARY_ADAPTER_BIN")
            .env_remove("CRABINARY_FAKE_ADAPTER_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let adapter_path = adapter.map_or_else(adapter_bin, Path::to_path_buf);
        command.env("CRABINARY_ADAPTER_BIN", adapter_path);
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take();
        let stderr = child.stderr.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, messages) = channel();
        let reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(body) = read_client_frame(&mut reader) {
                if sender.send(body).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            stderr,
            messages,
            pending: Vec::new(),
            reader: Some(reader),
        }
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn send(&mut self, message: &Value) {
        send(self.stdin.as_mut().unwrap(), message).unwrap();
    }

    fn next_message(&mut self) -> Value {
        let body = self
            .messages
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("timed out waiting for server message"));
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

    fn notification(&mut self, method: &str) -> Value {
        if let Some(index) = self
            .pending
            .iter()
            .position(|message| message["method"].as_str() == Some(method))
        {
            return self.pending.remove(index);
        }
        loop {
            let message = self.next_message();
            if message["method"].as_str() == Some(method) {
                return message;
            }
            self.pending.push(message);
        }
    }

    fn initialize(&mut self, workspace: &ClientWorkspace, capabilities: &Value) -> Value {
        self.initialize_with_options(
            workspace,
            capabilities,
            &json!({"trusted":false,"checkOnSave":false}),
        )
    }

    fn initialize_with_options(
        &mut self,
        workspace: &ClientWorkspace,
        capabilities: &Value,
        options: &Value,
    ) -> Value {
        self.send(&json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{
                "processId":null,
                "rootUri":workspace.root_uri(),
                "initializationOptions":options,
                "capabilities":capabilities
            }
        }));
        let reply = self.response(1);
        assert!(reply.get("error").is_none(), "initialize failed: {reply}");
        self.send(&json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        reply["result"]["capabilities"].clone()
    }

    fn open(&mut self, document: &str, version: i64, text: &str) {
        self.send(&json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{
                "uri":document,"languageId":"rust","version":version,"text":text
            }}
        }));
    }

    fn change(&mut self, document: &str, version: i64, text: &str) {
        self.send(&json!({
            "jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{
                "textDocument":{"uri":document,"version":version},
                "contentChanges":[{"text":text}]
            }
        }));
    }

    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "server did not exit before timeout"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stderr_text(&mut self) -> String {
        let mut text = String::new();
        if let Some(mut pipe) = self.stderr.take() {
            let _ = pipe.read_to_string(&mut text);
        }
        text
    }

    fn shutdown_and_exit(&mut self) {
        self.send(&json!({"jsonrpc":"2.0","id":100,"method":"shutdown"}));
        let reply = self.response(100);
        assert!(reply["result"].is_null(), "shutdown reply: {reply}");
        self.send(&json!({"jsonrpc":"2.0","method":"exit"}));
        drop(self.stdin.take());
        let status = self.wait_exit(Duration::from_secs(15));
        assert!(status.success(), "server exit: {status}");
        assert_eq!(self.stderr_text(), "");
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        drop(self.stdin.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn read_client_frame(reader: &mut BufReader<ChildStdout>) -> Option<Vec<u8>> {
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

fn frame(value: &Value) -> Vec<u8> {
    let body = sonic_rs::to_vec(value).unwrap();
    let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(&body);
    bytes
}

fn frame_with_extra_headers(value: &Value) -> Vec<u8> {
    let body = sonic_rs::to_vec(value).unwrap();
    let mut bytes = format!(
        "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    bytes.extend_from_slice(&body);
    bytes
}

#[test]
fn public_client_publishes_and_clears_syntax_diagnostics_over_stdio() {
    let workspace = ClientWorkspace::new("diagnostics-push");
    let file = workspace.write("src/lib.rs", BROKEN_SOURCE);
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let capabilities = client.initialize(&workspace, &json!({}));
    assert_eq!(capabilities["documentSymbolProvider"].as_bool(), Some(true));
    assert!(capabilities.get("diagnosticProvider").is_none());
    let document = uri(&file);
    client.open(&document, 1, BROKEN_SOURCE);
    let published = client.notification("textDocument/publishDiagnostics");
    assert_eq!(published["params"]["uri"].as_str(), Some(document.as_str()));
    assert_eq!(published["params"]["version"].as_i64(), Some(1));
    assert_eq!(
        published["params"]["diagnostics"],
        json!([{
            "range":range(1,12,1,13),
            "severity":1,
            "message":"expected expression, found `;`",
            "source":"rustc"
        }])
    );
    client.change(&document, 2, "pub fn main() {}\n");
    let cleared = client.notification("textDocument/publishDiagnostics");
    assert_eq!(cleared["params"]["version"].as_i64(), Some(2));
    assert_eq!(cleared["params"]["diagnostics"], json!([]));
    client.shutdown_and_exit();
}

#[test]
fn public_client_pulls_diagnostics_over_stdio() {
    let workspace = ClientWorkspace::new("diagnostics-pull");
    let file = workspace.write("src/lib.rs", BROKEN_SOURCE);
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let capabilities = client.initialize(&workspace, &json!({"textDocument":{"diagnostic":{}}}));
    assert_eq!(
        capabilities["diagnosticProvider"]["interFileDependencies"].as_bool(),
        Some(true)
    );
    let document = uri(&file);
    client.open(&document, 1, BROKEN_SOURCE);
    client.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":document}}
    }));
    let report = client.response(2);
    assert!(report.get("error").is_none(), "diagnostic error: {report}");
    let result = &report["result"];
    assert_eq!(result["kind"].as_str(), Some("full"));
    let result_id = result["resultId"].as_str().unwrap().to_owned();
    assert_eq!(
        result["items"],
        json!([{
            "range":range(1,12,1,13),
            "severity":1,
            "message":"expected expression, found `;`",
            "source":"rustc"
        }])
    );
    client.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":document},"previousResultId":result_id}
    }));
    let unchanged = client.response(3);
    assert_eq!(
        unchanged["result"],
        json!({"kind":"unchanged","resultId":result_id})
    );
    client.shutdown_and_exit();
}

#[test]
fn public_client_sees_overlay_type_errors_and_clears_them_in_both_modes() {
    for pull in [false, true] {
        let workspace = ClientWorkspace::new("type-errors");
        let file = workspace.write("src/lib.rs", "pub fn disk() {}\n");
        let mut client = LspClient::spawn(&workspace, None, &[]);
        let caps = if pull {
            json!({"textDocument":{"diagnostic":{}}})
        } else {
            json!({})
        };
        client.initialize(&workspace, &caps);
        let document = uri(&file);
        client.open(&document, 1, "pub fn value() -> u32 { false }\n");
        for id in [2, 3] {
            if id == 3 {
                client.change(&document, 2, "pub fn value() -> u32 { 1 }\n");
            }
            let items = if pull {
                client.send(
                    &json!({"jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic",
                    "params":{"textDocument":{"uri":document}}}),
                );
                client.response(id)["result"]["items"].clone()
            } else {
                let report = client.notification("textDocument/publishDiagnostics");
                assert_eq!(report["params"]["version"].as_i64(), Some(id - 1));
                report["params"]["diagnostics"].clone()
            };
            if id == 2 {
                assert!(items.as_array().unwrap().iter().any(|item| {
                    item["code"].as_str() == Some("E0308") && item["range"] == range(0, 24, 0, 29)
                }));
            } else {
                assert_eq!(items, json!([]));
            }
        }
        client.shutdown_and_exit();
    }
}

fn trusted_client(workspace: &ClientWorkspace, output: &ClientWorkspace) -> LspClient {
    let target = output.root().join("target");
    let store = output.root().join("store");
    let mut client = LspClient::spawn(
        workspace,
        None,
        &[
            ("CRABINARY_BIN", &crabinary_bin()),
            ("CARGO_NET_OFFLINE", Path::new("true")),
            ("CARGO_TARGET_DIR", &target),
            ("CARGO_BUILD_BUILD_DIR", &target),
            ("CRABINARY_STORE_DIR", &store),
        ],
    );
    client.initialize_with_options(
        workspace,
        &json!({"textDocument":{"diagnostic":{}}}),
        &json!({"trusted":true,"checkOnSave":true}),
    );
    client
}

fn save_then_format(client: &mut LspClient, document: &str) -> Value {
    client.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/didSave",
        "params":{"textDocument":{"uri":document}}
    }));
    client.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/formatting",
        "params":{"textDocument":{"uri":document},"options":{"tabSize":4,"insertSpaces":true}}
    }));
    let reply = client.response(3);
    assert!(reply.get("error").is_none(), "formatting failed: {reply}");
    reply["result"][0]["newText"].clone()
}

#[test]
fn public_client_member_grant_formats_without_checking_the_parent() {
    let parent = ClientWorkspace::new("parent");
    let output = ClientWorkspace::new("member-output");
    parent.write(
        "Cargo.toml",
        "[package]\nname='parent'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers=['member']\n",
    );
    parent.write("src/lib.rs", "pub fn parent() {}\n");
    parent.write(
        "build.rs",
        r#"fn main() { std::fs::write("parent-ran", "").unwrap(); }"#,
    );
    parent.write(
        "member/Cargo.toml",
        "[package]\nname='member'\nversion='0.1.0'\nedition='2024'\n",
    );
    let source = "pub fn member(){}\n";
    let document = uri(&parent.write("member/src/lib.rs", source));
    let member = ClientWorkspace(parent.root().join("member"));
    let mut client = trusted_client(&member, &output);
    client.open(&document, 1, source);
    assert_eq!(
        save_then_format(&mut client, &document),
        json!("pub fn member() {}\n")
    );
    assert!(!parent.root().join("parent-ran").exists());
    assert!(!output.root().join("target/.crabinary.lock").exists());
    client.shutdown_and_exit();
}

#[test]
fn public_client_clean_default_check_preserves_excluded_test_diagnostics() {
    let workspace = ClientWorkspace::new("excluded-test");
    let output = ClientWorkspace::new("check-output");
    workspace.write(
        "Cargo.toml",
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n",
    );
    workspace.write(
        "Cargo.lock",
        "version=4\n[[package]]\nname='probe'\nversion='0.1.0'\n",
    );
    workspace.write("src/main.rs", "fn main() {}\n");
    let source = "#[test]\nfn broken() { let _: u32 = false; }\n";
    let document = uri(&workspace.write("tests/broken.rs", source));
    let mut client = trusted_client(&workspace, &output);
    client.open(&document, 1, source);
    for id in [2, 4] {
        if id == 4 {
            assert!(save_then_format(&mut client, &document).is_str());
            let target = output.root().join("target");
            let lock = std::fs::File::open(target.join(".crabinary.lock")).unwrap();
            assert!(lock.metadata().unwrap().is_file());
            lock.try_lock_shared().unwrap();
            assert!(
                std::fs::read_dir(target.join("debug/deps"))
                    .unwrap()
                    .any(|entry| entry.unwrap().path().join("libprobe.rmeta").is_file()),
                "default check did not produce probe metadata"
            );
        }
        client.send(&json!({
            "jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic",
            "params":{"textDocument":{"uri":document}}
        }));
        let report = client.response(id);
        assert!(
            report["result"]["items"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["code"].as_str() == Some("E0308"))
            }),
            "missing integration test type error: {report}"
        );
    }
    client.shutdown_and_exit();
}

fn assert_binding_token(encoded: &Value, variable: u64) {
    let words = encoded
        .as_array()
        .unwrap()
        .iter()
        .map(|word| word.as_u64().unwrap())
        .collect::<Vec<_>>();
    let mut line = 0;
    let mut column = 0;
    assert!(words.as_chunks::<5>().0.iter().any(|token| {
        line += token[0];
        column = if token[0] == 0 {
            column + token[1]
        } else {
            token[1]
        };
        (line, column, token[2], token[3]) == (6, 8, 5, variable)
    }));
}

#[test]
fn workspace_symbols_return_to_disk_when_the_last_overlay_closes() {
    let workspace = ClientWorkspace::new("symbols-disk");
    let file = workspace.write("src/lib.rs", "pub fn saved_item() {}\n");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    client.initialize(&workspace, &json!({"workspace":{"symbol":{}}}));
    let document = uri(&file);
    client.open(&document, 1, "pub fn overlay_item() {}\n");
    for (id, expected) in [(2, "overlay_item"), (3, "saved_item")] {
        if id == 3 {
            client.send(&json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                "params":{"textDocument":{"uri":document}}}));
        }
        client.send(&json!({"jsonrpc":"2.0","id":id,"method":"workspace/symbol",
            "params":{"query":"_item"}}));
        let reply = client.response(id);
        let symbols = reply["result"].as_array().unwrap();
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0]["name"].as_str(), Some(expected));
    }
    client.shutdown_and_exit();
}

#[test]
fn public_client_gets_typed_ranges_tokens_hints_and_overlay_symbols() {
    let workspace = ClientWorkspace::new("typed");
    let file = workspace.write("src/lib.rs", "pub fn disk() {}\n");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let caps = client.initialize(
        &workspace,
        &json!({
            "workspace":{"symbol":{}},
            "textDocument":{
                "foldingRange":{},"selectionRange":{},"inlayHint":{},
                "semanticTokens":{"requests":{"full":true},"formats":["relative"],
                    "tokenTypes":["variable","function"],"tokenModifiers":[]}
            }
        }),
    );
    let legend = caps["semanticTokensProvider"]["legend"]["tokenTypes"]
        .as_array()
        .unwrap();
    let variable = legend
        .iter()
        .position(|name| name.as_str() == Some("variable"))
        .unwrap();
    assert_eq!(legend.len(), 2);
    let document = uri(&file);
    client.open(&document, 1, OVERLAY_SOURCE);
    let pos = json!({"line":6,"character":17});
    for (id, method, params) in [
        (2, "textDocument/foldingRange", json!({})),
        (3, "textDocument/selectionRange", json!({"positions":[pos]})),
        (4, "textDocument/semanticTokens/full", json!({})),
        (5, "textDocument/inlayHint", json!({"range":range(6,0,7,0)})),
        (6, "workspace/symbol", json!({"query":"add"})),
        (7, "textDocument/selectionRange", json!({"positions":"bad"})),
        (8, "textDocument/inlayHint", json!({"range":range(6,2,6,1)})),
    ] {
        let mut params = params;
        if id != 6 {
            params["textDocument"] = json!({"uri":document});
        }
        client.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        let reply = client.response(id);
        let result = &reply["result"];
        match id {
            2 => assert!(
                result
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|fold| fold["startLine"].as_u64() == Some(1))
            ),
            3 => {
                assert_eq!(result[0]["range"], range(6, 16, 6, 19));
                assert!(result[0]["parent"]["range"].is_object());
            }
            4 => assert_binding_token(&result["data"], u64::try_from(variable).unwrap()),
            5 => assert!(result.as_array().unwrap().iter().any(|hint| {
                hint["position"] == json!({"line":6,"character":13})
                    && hint["label"].as_str().unwrap().contains("u32")
            })),
            6 => {
                assert_eq!(result[0]["name"].as_str(), Some("add"));
                assert_eq!(
                    result[0]["location"]["uri"].as_str(),
                    Some(document.as_str())
                );
            }
            _ => assert_eq!(reply["error"]["code"].as_i64(), Some(-32_602)),
        }
    }
    client.shutdown_and_exit();
}

#[test]
fn public_client_rejects_empty_json_and_reads_the_pipelined_initialize() {
    let workspace = ClientWorkspace::new("empty-body");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let mut input = b"Content-Length: 0\r\n\r\n".to_vec();
    input.extend(frame(&json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"rootUri":workspace.root_uri(),"capabilities":{}}
    })));
    client.send_raw(&input);

    let error = client.next_message();
    assert!(error.get("id").unwrap().is_null());
    assert_eq!(error["error"]["code"].as_i64(), Some(-32_700));
    let initialized = client.next_message();
    assert_eq!(initialized["id"].as_i64(), Some(1));
    assert_eq!(
        initialized["result"]["capabilities"]["positionEncoding"].as_str(),
        Some("utf-16")
    );
    client.shutdown_and_exit();
}

#[test]
fn public_client_handles_framing_errors_and_pipelined_messages_over_stdio() {
    let workspace = ClientWorkspace::new("framing");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let init = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{
            "rootUri":workspace.root_uri(),
            "capabilities":{},
            "initializationOptions":{"trusted":false}
        }
    });
    let symbol = json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
        "params":{"textDocument":{"uri":"file:///nonexistent/lib.rs"}}
    });
    let mut pipelined = frame_with_extra_headers(&init);
    pipelined.extend_from_slice(&frame(&symbol));
    client.send_raw(&pipelined);
    let initialized = client.response(1);
    assert_eq!(
        initialized["result"]["capabilities"]["positionEncoding"].as_str(),
        Some("utf-16")
    );
    let missing_document = client.response(2);
    assert_eq!(missing_document["error"]["code"].as_i64(), Some(-32_602));
    let invalid_json = b"{not json";
    let mut bad = format!("Content-Length: {}\r\n\r\n", invalid_json.len()).into_bytes();
    bad.extend_from_slice(invalid_json);
    client.send_raw(&bad);
    let parse_error = client.next_message();
    assert_eq!(parse_error["error"]["code"].as_i64(), Some(-32_700));
    client.send(&json!({"jsonrpc":"1.0","id":3,"method":"initialize"}));
    let invalid_request = client.response(3);
    assert_eq!(invalid_request["error"]["code"].as_i64(), Some(-32_600));
    client.shutdown_and_exit();
}

fn wait_for_worker_inspect(log: &Path, role: &str, timeout: Duration) -> u64 {
    let deadline = Instant::now() + timeout;
    loop {
        let found = std::fs::read_to_string(log).ok().and_then(|text| {
            text.lines().find_map(|line| {
                let record = sonic_rs::from_str::<Value>(line).ok()?;
                if record["event"].as_str() == Some("inspect")
                    && record["role"].as_str() == Some(role)
                    && record["query"].as_u64() == Some(2)
                {
                    Some(record["pid"].as_u64().unwrap())
                } else {
                    None
                }
            })
        });
        if let Some(pid) = found {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "worker did not inspect within timeout"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn worker_records(log: &Path, role: &str) -> (Vec<u64>, Vec<u64>) {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut starts = Vec::new();
    let mut inspections = Vec::new();
    for line in text.lines() {
        let Ok(record) = sonic_rs::from_str::<Value>(line) else {
            continue;
        };
        if record["role"].as_str() != Some(role) {
            continue;
        }
        match record["event"].as_str() {
            Some("start") => starts.push(record["pid"].as_u64().unwrap()),
            Some("inspect") if record["query"].as_u64() == Some(2) => {
                inspections.push(record["pid"].as_u64().unwrap());
            }
            _ => {}
        }
    }
    (starts, inspections)
}

fn install_executable(target: &Path, contents: &str) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = target.file_name().unwrap().to_string_lossy();
    let pid = std::process::id();
    let temp_name = format!("{name}.{pid}.{seq}.tmp");
    let temp = target.with_file_name(temp_name);
    std::fs::write(&temp, contents)?;
    let result = (|| {
        let status = Command::new("/usr/bin/install")
            .args(["-m", "0755"])
            .arg(&temp)
            .arg(target)
            .status()?;
        if !status.success() {
            return Err(std::io::Error::other(format!(
                "/usr/bin/install failed: {status}"
            )));
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&temp);
    result
}

#[test]
fn public_client_recovers_killed_worker_over_stdio() {
    let workspace = ClientWorkspace::new("recovery");
    let adapter = workspace.path("fake_adapter.py");
    install_executable(Path::new(&adapter), FAKE_WORKER).unwrap();
    let log = workspace.path("worker.log");
    let block = workspace.path("block");
    std::fs::write(&block, "").unwrap();
    let document = uri(&workspace.path("src/lib.rs"));
    let mut client = LspClient::spawn(
        &workspace,
        Some(Path::new(&adapter)),
        &[
            ("CRABINARY_FAKE_ADAPTER_LOG", Path::new(&log)),
            ("CRABINARY_FAKE_ADAPTER_BLOCK", Path::new(&block)),
        ],
    );
    client.initialize(&workspace, &json!({}));
    client.open(&document, 1, "fn main() {}\n");
    client.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
        "params":{"textDocument":{"uri":document}}
    }));
    let pid = wait_for_worker_inspect(Path::new(&log), "syntax", Duration::from_secs(20));
    let target = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::kill_process(target, rustix::process::Signal::KILL).unwrap();
    std::fs::remove_file(&block).unwrap();
    let reply = client.response(2);
    assert!(
        reply.get("error").is_none(),
        "recovered request failed: {reply}"
    );
    assert_eq!(reply["result"], json!([]));
    let (starts, inspections) = worker_records(Path::new(&log), "syntax");
    assert_eq!(starts.len(), 2, "expected one restart: {starts:?}");
    assert_eq!(starts[0], pid);
    assert_ne!(starts[0], starts[1]);
    assert_eq!(
        inspections, starts,
        "expected one symbol request per worker"
    );
    client.shutdown_and_exit();
}

#[test]
fn public_client_commits_rename_through_manager_over_stdio() {
    let workspace = ClientWorkspace::new("rename");
    let file = workspace.write("src/lib.rs", "fn placeholder() {}\n");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let capabilities = client.initialize(
        &workspace,
        &json!({"workspace":{"workspaceEdit":{"documentChanges":true}}}),
    );
    assert_eq!(
        capabilities["renameProvider"],
        json!({"prepareProvider":true})
    );
    let document = uri(&file);
    client.open(&document, 1, OVERLAY_SOURCE);
    client.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/prepareRename",
        "params":{"textDocument":{"uri":document},"position":{"line":1,"character":3}}
    }));
    let prepared = client.response(2);
    assert!(
        prepared.get("error").is_none(),
        "prepareRename failed: {prepared}"
    );
    assert_eq!(prepared["result"], range(1, 3, 1, 6));
    client.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/rename",
        "params":{
            "textDocument":{"uri":document},
            "position":{"line":1,"character":3},
            "newName":"sum"
        }
    }));
    let renamed = client.response(3);
    assert!(renamed.get("error").is_none(), "rename failed: {renamed}");
    assert_eq!(
        renamed["result"],
        json!({"documentChanges":[{
            "textDocument":{"uri":document,"version":1},
            "edits":[
                {"range":range(1,3,1,6),"newText":"sum"},
                {"range":range(6,16,6,19),"newText":"sum"}
            ]
        }]})
    );
    client.shutdown_and_exit();
}

#[test]
fn public_client_reports_incomplete_rename_analysis_over_stdio() {
    let workspace = ClientWorkspace::new("rename-incomplete");
    let file = workspace.write("src/lib.rs", ERROR_SOURCE);
    let mut client = LspClient::spawn(&workspace, None, &[]);
    client.initialize(
        &workspace,
        &json!({"workspace":{"workspaceEdit":{"documentChanges":true}}}),
    );
    let document = uri(&file);
    client.open(&document, 1, ERROR_SOURCE);
    client.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/rename",
        "params":{
            "textDocument":{"uri":document},
            "position":{"line":0,"character":3},
            "newName":"sum"
        }
    }));
    let reply = client.response(2);
    assert_eq!(reply["error"]["code"].as_i64(), Some(-32_803));
    assert_eq!(
        reply["error"]["message"].as_str(),
        Some("analysis is incomplete")
    );
    assert!(reply.get("result").is_none());
    client.shutdown_and_exit();
}

#[test]
fn public_client_normalizes_dotted_document_uri_against_open_overlay() {
    let workspace = ClientWorkspace::new("normalize");
    let file = workspace.write("src/lib.rs", "fn placeholder() {}\n");
    let dotted = format!("file://{}/./src/lib.rs", workspace.root().to_str().unwrap());
    let mut client = LspClient::spawn(&workspace, None, &[]);
    client.initialize(
        &workspace,
        &json!({"workspace":{"workspaceEdit":{"documentChanges":true}}}),
    );
    client.open(&dotted, 1, OVERLAY_SOURCE);
    client.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
        "params":{"textDocument":{"uri":dotted}}
    }));
    let symbols = client.response(2)["result"].clone();
    assert_eq!(symbols.as_array().map(sonic_rs::Array::len), Some(2));
    assert_eq!(symbols[0]["name"].as_str(), Some("add"));
    assert_eq!(symbols[0]["range"], range(1, 0, 3, 1));
    assert_eq!(symbols[0]["selectionRange"], range(1, 3, 1, 6));
    assert_eq!(symbols[1]["name"].as_str(), Some("main"));
    client.send(&json!({
        "jsonrpc":"2.0","id":3,"method":"textDocument/definition",
        "params":{"textDocument":{"uri":dotted},"position":{"line":6,"character":16}}
    }));
    let definition = client.response(3);
    assert!(
        definition.get("error").is_none(),
        "definition failed: {definition}"
    );
    assert_eq!(
        definition["result"],
        json!([{"uri":uri(&file),"range":range(1,3,1,6)}])
    );
    client.send(&json!({
        "jsonrpc":"2.0","id":4,"method":"textDocument/rename",
        "params":{
            "textDocument":{"uri":dotted},
            "position":{"line":1,"character":3},
            "newName":"sum"
        }
    }));
    let renamed = client.response(4);
    assert!(renamed.get("error").is_none(), "rename failed: {renamed}");
    assert_eq!(
        renamed["result"],
        json!({"documentChanges":[{
            "textDocument":{"uri":uri(&file),"version":1},
            "edits":[
                {"range":range(1,3,1,6),"newText":"sum"},
                {"range":range(6,16,6,19),"newText":"sum"}
            ]
        }]})
    );
    client.shutdown_and_exit();
}

#[test]
fn public_client_omits_rename_capability_without_versioned_edits() {
    let workspace = ClientWorkspace::new("capabilities");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let capabilities = client.initialize(&workspace, &json!({}));
    assert!(capabilities.get("renameProvider").is_none());
    assert_eq!(capabilities["documentSymbolProvider"].as_bool(), Some(true));
    client.shutdown_and_exit();
}

#[test]
fn public_client_exits_one_on_exit_before_shutdown() {
    let workspace = ClientWorkspace::new("exit-before-shutdown");
    let mut client = LspClient::spawn(&workspace, None, &[]);
    client.initialize(&workspace, &json!({}));
    client.send(&json!({"jsonrpc":"2.0","method":"exit"}));
    let status = client.wait_exit(Duration::from_secs(15));
    assert_eq!(status.code(), Some(1));
    assert_eq!(client.stderr_text(), "");
}

fn quick_fix_reply(name: &str, source: &str) -> Value {
    quick_fix_reply_in(
        name,
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        &[("src/lib.rs", source)],
        "src/lib.rs",
    )
}

fn quick_fix_reply_in(
    name: &str,
    manifest: &str,
    files: &[(&str, &str)],
    document_relative: &str,
) -> Value {
    let workspace = ClientWorkspace::new(name);
    workspace.write("Cargo.toml", manifest);
    let mut file = None;
    let mut source = None;
    for &(relative, text) in files {
        let path = workspace.write(relative, text);
        if relative == document_relative {
            file = Some(path);
            source = Some(text);
        }
    }
    let file = file.unwrap();
    let source = source.unwrap();
    let mut client = LspClient::spawn(&workspace, None, &[]);
    let capabilities = client.initialize_with_options(
        &workspace,
        &json!({
            "textDocument":{
                "codeAction":{
                    "codeActionLiteralSupport":{
                        "codeActionKind":{"valueSet":["quickfix"]}
                    }
                }
            },
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({"trusted":true,"checkOnSave":false}),
    );
    assert!(
        !capabilities["codeActionProvider"].is_null(),
        "code actions unavailable: {capabilities}"
    );
    let document = uri(&file);
    client.open(&document, 1, source);
    let start = u64::try_from(source.find("mut").unwrap()).unwrap();
    let offset = usize::try_from(start).unwrap();
    let prefix = &source[..offset];
    let line = u64::try_from(prefix.bytes().filter(|byte| *byte == b'\n').count()).unwrap();
    let column = u64::try_from(match prefix.rfind('\n') {
        Some(newline) => offset - (newline + 1),
        None => offset,
    })
    .unwrap();
    client.send(&json!({
        "jsonrpc":"2.0","id":2,"method":"textDocument/codeAction",
        "params":{
            "textDocument":{"uri":document},
            "range":range(line,column,line,column+3),
            "context":{"diagnostics":[]}
        }
    }));
    let reply = client.response(2);
    client.shutdown_and_exit();
    reply
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_the_normal_variant() {
    let source = "pub fn f() -> i32 { let mut n = 0; #[cfg(not(test))] { n += 1; } n }\n";
    let reply = quick_fix_reply("quickfix-withheld", source);
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_in_all_variants() {
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let reply = quick_fix_reply("quickfix-preserved", source);
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(source.find("mut").unwrap()).unwrap())
    );
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_the_test_profile() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[profile.test]\ndebug-assertions=false\n";
    let source = "pub fn f() -> i32 { let mut n = 0; #[cfg(all(test,not(debug_assertions)))] { n += 1; } n }\n";
    let reply = quick_fix_reply_in(
        "quickfix-test-profile-withheld",
        manifest,
        &[("src/lib.rs", source)],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_under_the_test_profile() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[profile.test]\ndebug-assertions=false\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-test-profile-preserved",
        manifest,
        &[("src/lib.rs", source)],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(source.find("mut").unwrap()).unwrap())
    );
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_another_target_owning_the_source() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    let source = "pub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn f() { let mut t = crate::T; t.touch(); }\n";
    let main = "#[path = \"lib.rs\"]\nmod api;\nstruct T;\nimpl T { fn touch(&mut self) {} }\nfn main() { api::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-other-target-withheld",
        manifest,
        &[("src/lib.rs", source), ("src/main.rs", main)],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_another_target_under_the_test_profile() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[profile.test]\ndebug-assertions=false\n";
    let source = "pub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn f() { let mut t = crate::T; #[cfg(not(debug_assertions))] t.touch(); }\n";
    let main = "#[path = \"lib.rs\"]\nmod api;\nstruct T;\nimpl T { fn touch(&mut self) {} }\nfn main() { api::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-other-target-test-profile-withheld",
        manifest,
        &[("src/lib.rs", source), ("src/main.rs", main)],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_in_another_owning_target() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let main = "#[path = \"lib.rs\"]\nmod api;\nfn main() { api::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-other-target-preserved",
        manifest,
        &[("src/lib.rs", source), ("src/main.rs", main)],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(source.find("mut").unwrap()).unwrap())
    );
}

#[test]
fn public_client_withholds_quick_fix_when_owner_environment_includes_mutation() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); include!(concat!(env!(\"CARGO_CRATE_NAME\"), \".rs\")); }\n";
    let main = "#[path = \"../lib.rs\"]\nmod api;\nfn main() { api::f(); }\n";
    let library_include = "{ assert_eq!(n, 7); }\n";
    let unchanged_include = "{ assert_eq!(n, 7); }\n";
    let mutating_include = "{ n += 1; assert_eq!(n, 8); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-owner-environment-withheld",
        manifest,
        &[
            ("src/lib.rs", source),
            ("src/probe.rs", library_include),
            ("src/appbin.rs", mutating_include),
            ("src/bin/appbin.rs", main),
        ],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
    let preserved_reply = quick_fix_reply_in(
        "quickfix-owner-environment-preserved",
        manifest,
        &[
            ("src/lib.rs", source),
            ("src/probe.rs", library_include),
            ("src/appbin.rs", unchanged_include),
            ("src/bin/appbin.rs", main),
        ],
        "src/lib.rs",
    );
    assert!(
        preserved_reply.get("error").is_none(),
        "codeAction failed: {preserved_reply}"
    );
    let actions = preserved_reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(source.find("mut").unwrap()).unwrap())
    );
}

#[test]
fn public_client_preserves_quick_fix_when_other_target_does_not_read_the_source() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let main = "fn main() {}\n";
    let reply = quick_fix_reply_in(
        "quickfix-other-target-not-reading-preserved",
        manifest,
        &[("src/lib.rs", source), ("src/main.rs", main)],
        "src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_a_peer_workspace_member_including_the_source() {
    let manifest = "[workspace]\nmembers=['a','b']\nresolver='2'\n";
    let shared = "pub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn f() { let mut t = crate::T; t.touch(); }\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n";
    let b_source = "#[path = \"../../a/src/lib.rs\"]\nmod api;\npub struct T;\nimpl T { pub fn touch(&mut self) {} }\npub fn run() { api::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-peer-member-withheld",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", shared),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
        ],
        "a/src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_for_a_peer_workspace_member_including_the_source() {
    let manifest = "[workspace]\nmembers=['a','b']\nresolver='2'\n";
    let shared = "pub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn f() { let mut t = crate::T; t.touch(); }\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n";
    let b_source = "#[path = \"../../a/src/lib.rs\"]\nmod api;\npub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn run() { api::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-peer-member-preserved",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", shared),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
        ],
        "a/src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    let column = shared.lines().nth(2).unwrap().find("mut").unwrap();
    assert_eq!(edit["range"]["start"]["line"].as_u64(), Some(2));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(column).unwrap())
    );
}

#[test]
fn public_client_withholds_quick_fix_when_peer_feature_context_mutates_default_member() {
    let manifest = "[workspace]\nmembers=['a','b']\ndefault-members=['a']\nresolver='2'\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n[features]\npeer=[]\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n[dependencies]\na={path='../a',features=['peer']}\n";
    let source =
        "pub fn f() -> i32 { let mut n = 0; #[cfg(not(feature=\"peer\"))] { n += 1; } n }\n";
    let b_source = "pub fn run() { a::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-peer-feature-default-member-withheld",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", source),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
        ],
        "a/src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_without_mutation_for_peer_enabled_default_member() {
    let manifest = "[workspace]\nmembers=['a','b']\ndefault-members=['a']\nresolver='2'\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n[features]\npeer=[]\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n[dependencies]\na={path='../a',features=['peer']}\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let b_source = "pub fn run() { a::f(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-peer-feature-default-member-preserved",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", source),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
        ],
        "a/src/lib.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_edit_removes_only_mut_with_space(source, edit);
}

fn mut_position(source: &str) -> (u64, u64) {
    let start = source.find("mut").unwrap();
    let prefix = &source[..start];
    let line = u64::try_from(prefix.bytes().filter(|byte| *byte == b'\n').count()).unwrap();
    let column = match prefix.rfind('\n') {
        Some(newline) => start - (newline + 1),
        None => start,
    };
    (line, u64::try_from(column).unwrap())
}

fn assert_edit_removes_only_mut_with_space(source: &str, edit: &Value) {
    let replacement = edit["newText"].as_str().unwrap();
    assert_eq!(replacement, "");
    let (line, column) = mut_position(source);
    assert_eq!(edit["range"]["start"]["line"].as_u64(), Some(line));
    assert_eq!(edit["range"]["start"]["character"].as_u64(), Some(column));
    assert_eq!(edit["range"]["end"]["line"].as_u64(), Some(line));
    let line_start: usize = source
        .split_inclusive('\n')
        .take(usize::try_from(line).unwrap())
        .map(str::len)
        .sum();
    let start = line_start
        + usize::try_from(edit["range"]["start"]["character"].as_u64().unwrap()).unwrap();
    let end =
        line_start + usize::try_from(edit["range"]["end"]["character"].as_u64().unwrap()).unwrap();
    let mut applied = String::with_capacity(source.len());
    applied.push_str(&source[..start]);
    applied.push_str(replacement);
    applied.push_str(&source[end..]);
    let expected = source.replacen("mut ", "", 1);
    assert_eq!(applied, expected);
}

fn saved_rmeta_exists(deps: &Path, dependency: &str) -> bool {
    let prefix = format!("lib{dependency}");
    let mut pending = vec![deps.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir).unwrap();
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if let Some(file_name) = path.file_name().and_then(OsStr::to_str)
                && file_name.starts_with(&prefix)
                && std::path::Path::new(file_name).extension() == Some(OsStr::new("rmeta"))
            {
                return true;
            }
        }
    }
    false
}

fn warmed_quick_fix_reply_in(
    name: &str,
    manifest: &str,
    files: &[(&str, &str)],
    document_relative: &str,
    dependency: &str,
) -> Value {
    warmed_quick_fix_reply_in_with_setup(
        name,
        manifest,
        files,
        document_relative,
        dependency,
        |_, _| {},
    )
}

fn warmed_quick_fix_reply_in_with_setup<F>(
    name: &str,
    manifest: &str,
    files: &[(&str, &str)],
    document_relative: &str,
    dependency: &str,
    setup: F,
) -> Value
where
    F: FnOnce(&ClientWorkspace, &ClientWorkspace),
{
    let workspace = ClientWorkspace::new(name);
    let output = ClientWorkspace::new(&format!("{name}-output"));
    workspace.write("Cargo.toml", manifest);
    let mut file = None;
    let mut source = None;
    for &(relative, text) in files {
        let path = workspace.write(relative, text);
        if relative == document_relative {
            file = Some(path);
            source = Some(text);
        }
    }
    let file = file.unwrap();
    let source = source.unwrap();
    setup(&workspace, &output);
    let target = output.root().join("target");
    let store = output.root().join("store");
    let mut client = LspClient::spawn(
        &workspace,
        None,
        &[
            ("CRABINARY_BIN", &crabinary_bin()),
            ("CARGO_NET_OFFLINE", Path::new("true")),
            ("CARGO_TARGET_DIR", &target),
            ("CARGO_BUILD_BUILD_DIR", &target),
            ("CRABINARY_STORE_DIR", &store),
        ],
    );
    let capabilities = client.initialize_with_options(
        &workspace,
        &json!({
            "textDocument":{
                "diagnostic":{},
                "codeAction":{
                    "codeActionLiteralSupport":{
                        "codeActionKind":{"valueSet":["quickfix"]}
                    }
                }
            },
            "workspace":{"workspaceEdit":{"documentChanges":true}}
        }),
        &json!({"trusted":true,"checkOnSave":true}),
    );
    assert!(
        !capabilities["codeActionProvider"].is_null(),
        "code actions unavailable: {capabilities}"
    );
    let document = uri(&file);
    client.open(&document, 1, source);
    assert!(save_then_format(&mut client, &document).is_str());
    client.send(&json!({
        "jsonrpc":"2.0","id":4,"method":"textDocument/diagnostic",
        "params":{"textDocument":{"uri":document}}
    }));
    let report = client.response(4);
    assert!(report.get("error").is_none(), "diagnostic failed: {report}");
    let items = report["result"]["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .all(|item| item["severity"].as_i64() != Some(1)),
        "warmed check reported errors: {report}"
    );
    let deps = target.join("debug/deps");
    assert!(
        saved_rmeta_exists(&deps, dependency),
        "saved dependency metadata missing in {deps:?}"
    );
    let (line, column) = mut_position(source);
    client.send(&json!({
        "jsonrpc":"2.0","id":5,"method":"textDocument/codeAction",
        "params":{
            "textDocument":{"uri":document},
            "range":range(line,column,line,column+3),
            "context":{"diagnostics":[]}
        }
    }));
    let reply = client.response(5);
    client.shutdown_and_exit();
    reply
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_the_test_profile_of_a_saved_dependency() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[dependencies]\ndep={path='dep'}\n[workspace]\nmembers=['dep']\n[profile.test]\ndebug-assertions=false\n";
    let source = "pub fn f() { let mut t = dep::T; t.touch(); }\n";
    let dep_manifest = "[package]\nname='dep'\nversion='0.1.0'\nedition='2024'\n";
    let dep_source = "pub struct T;\nimpl T {\n    #[cfg(debug_assertions)]\n    pub fn touch(&self) {}\n    #[cfg(not(debug_assertions))]\n    pub fn touch(&mut self) {}\n}\n";
    let lock = "version = 4\n[[package]]\nname = \"dep\"\nversion = \"0.1.0\"\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\ndependencies = [\"dep\"]\n";
    let reply = warmed_quick_fix_reply_in(
        "quickfix-saved-dependency-test-profile-withheld",
        manifest,
        &[
            ("src/lib.rs", source),
            ("dep/Cargo.toml", dep_manifest),
            ("dep/src/lib.rs", dep_source),
            ("Cargo.lock", lock),
        ],
        "src/lib.rs",
        "dep",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_for_both_profiles_of_a_saved_dependency() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[dependencies]\ndep={path='dep'}\n[workspace]\nmembers=['dep']\n";
    let source = "pub fn f() { let mut t = dep::T; t.touch(); }\n";
    let dep_manifest = "[package]\nname='dep'\nversion='0.1.0'\nedition='2024'\n";
    let dep_source = "pub struct T;\nimpl T {\n    #[cfg(debug_assertions)]\n    pub fn touch(&self) {}\n    #[cfg(not(debug_assertions))]\n    pub fn touch(&self) {}\n}\n";
    let lock = "version = 4\n[[package]]\nname = \"dep\"\nversion = \"0.1.0\"\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\ndependencies = [\"dep\"]\n";
    let reply = warmed_quick_fix_reply_in(
        "quickfix-saved-dependency-test-profile-preserved",
        manifest,
        &[
            ("src/lib.rs", source),
            ("dep/Cargo.toml", dep_manifest),
            ("dep/src/lib.rs", dep_source),
            ("Cargo.lock", lock),
        ],
        "src/lib.rs",
        "dep",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(source.find("mut").unwrap()).unwrap())
    );
}

#[test]
fn public_client_preserves_quick_fix_in_simple_member_with_excluded_leaf_dependency() {
    let manifest = "[workspace]\nmembers=['a','b']\nexclude=['leaf']\nresolver='2'\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nleaf={path='../leaf'}\n";
    let leaf_manifest = "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let b_source = "pub fn run() { leaf::touch(); }\n";
    let leaf_source = "pub fn touch() {}\n";
    let lock = "version = 4\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"leaf\"]\n[[package]]\nname = \"leaf\"\nversion = \"0.1.0\"\n";
    let reply = warmed_quick_fix_reply_in(
        "quickfix-excluded-leaf-simple-member-preserved",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", source),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
            ("leaf/Cargo.toml", leaf_manifest),
            ("leaf/src/lib.rs", leaf_source),
            ("Cargo.lock", lock),
        ],
        "a/src/lib.rs",
        "leaf",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_edit_removes_only_mut_with_space(source, edit);
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_an_excluded_leaf_depending_on_exact_source_bytes()
{
    let manifest = "[workspace]\nmembers=['a','b']\nexclude=['leaf']\nresolver='2'\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nleaf={path='../leaf'}\n";
    let leaf_manifest = "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let b_source = "pub fn run() { leaf::touch(); }\n";
    let leaf_source =
        "pub fn touch() {}\nconst _: &[u8; 48] = include_bytes!(\"../../a/src/lib.rs\");\n";
    let lock = "version = 4\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"leaf\"]\n[[package]]\nname = \"leaf\"\nversion = \"0.1.0\"\n";
    let reply = warmed_quick_fix_reply_in(
        "quickfix-excluded-leaf-exact-bytes-withheld",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", source),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
            ("leaf/Cargo.toml", leaf_manifest),
            ("leaf/src/lib.rs", leaf_source),
            ("Cargo.lock", lock),
        ],
        "a/src/lib.rs",
        "leaf",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_the_default_feature_binary_owner_via_an_excluded_leaf_workspace()
 {
    let manifest = "[workspace]\nmembers=['a','b']\nexclude=['leaf']\nresolver='2'\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n[features]\npeer=[]\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n[dependencies]\na={path='../a',features=['peer']}\nleaf={path='../leaf'}\n";
    let leaf_manifest = "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n";
    let source = "pub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn f() { let mut t = crate::T; t.touch(); }\n";
    let main_source = "pub struct T;\nimpl T { pub fn touch(&mut self) {} }\n#[cfg(not(feature = \"peer\"))]\n#[path = \"lib.rs\"]\nmod api;\nfn main() { #[cfg(not(feature = \"peer\"))] { api::f(); } }\n";
    let b_source = "pub fn run() { a::f(); leaf::touch(); }\n";
    let leaf_source = "pub fn touch() {}\n";
    let lock = "version = 4\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"a\", \"leaf\"]\n[[package]]\nname = \"leaf\"\nversion = \"0.1.0\"\n";
    let reply = warmed_quick_fix_reply_in(
        "quickfix-excluded-leaf-peer-binary-owner-withheld",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", source),
            ("a/src/main.rs", main_source),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
            ("leaf/Cargo.toml", leaf_manifest),
            ("leaf/src/lib.rs", leaf_source),
            ("Cargo.lock", lock),
        ],
        "a/src/lib.rs",
        "leaf",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_for_the_library_and_default_feature_binary_owners_via_an_excluded_leaf_workspace()
 {
    let manifest = "[workspace]\nmembers=['a','b']\nexclude=['leaf']\nresolver='2'\n";
    let a_manifest = "[package]\nname='a'\nversion='0.1.0'\nedition='2024'\n[features]\npeer=[]\n";
    let b_manifest = "[package]\nname='b'\nversion='0.1.0'\nedition='2024'\n[dependencies]\na={path='../a',features=['peer']}\nleaf={path='../leaf'}\n";
    let leaf_manifest = "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n";
    let source = "pub struct T;\nimpl T { pub fn touch(&self) {} }\npub fn f() { let mut t = crate::T; t.touch(); }\n";
    let main_source = "pub struct T;\nimpl T { pub fn touch(&self) {} }\n#[cfg(not(feature = \"peer\"))]\n#[path = \"lib.rs\"]\nmod api;\nfn main() { #[cfg(not(feature = \"peer\"))] { api::f(); } }\n";
    let b_source = "pub fn run() { a::f(); leaf::touch(); }\n";
    let leaf_source = "pub fn touch() {}\n";
    let lock = "version = 4\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"a\", \"leaf\"]\n[[package]]\nname = \"leaf\"\nversion = \"0.1.0\"\n";
    let reply = warmed_quick_fix_reply_in(
        "quickfix-excluded-leaf-peer-binary-owner-preserved",
        manifest,
        &[
            ("a/Cargo.toml", a_manifest),
            ("a/src/lib.rs", source),
            ("a/src/main.rs", main_source),
            ("b/Cargo.toml", b_manifest),
            ("b/src/lib.rs", b_source),
            ("leaf/Cargo.toml", leaf_manifest),
            ("leaf/src/lib.rs", leaf_source),
            ("Cargo.lock", lock),
        ],
        "a/src/lib.rs",
        "leaf",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_edit_removes_only_mut_with_space(source, edit);
}

#[test]
fn public_client_preserves_quick_fix_when_build_false_ignores_a_symlinked_root_build_script() {
    let manifest =
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\nbuild=false\n[workspace]\n";
    let source = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
    let lock = "version = 4\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\n";
    let reply = warmed_quick_fix_reply_in_with_setup(
        "quickfix-build-false-symlinked-build-script-preserved",
        manifest,
        &[("src/lib.rs", source), ("Cargo.lock", lock)],
        "src/lib.rs",
        "probe",
        |workspace, output| {
            let target = output.write("build-target.rs", "fn main() {}\n");
            std::os::unix::fs::symlink(&target, workspace.root().join("build.rs")).unwrap();
        },
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_edit_removes_only_mut_with_space(source, edit);
}

#[test]
fn public_client_withholds_quick_fix_that_breaks_a_second_module_loading_the_same_source() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    let library =
        "pub mod left;\npub mod right;\npub fn run() { left::api::f(); right::api::f(); }\n";
    let left =
        "pub struct T;\nimpl T { pub fn touch(&self) {} }\n#[path = \"shared.rs\"]\npub mod api;\n";
    let right = "pub struct T;\nimpl T { pub fn touch(&mut self) {} }\n#[path = \"shared.rs\"]\npub mod api;\n";
    let shared = "pub fn f() { let mut t = super::T; t.touch(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-second-module-withheld",
        manifest,
        &[
            ("src/lib.rs", library),
            ("src/left.rs", left),
            ("src/right.rs", right),
            ("src/shared.rs", shared),
        ],
        "src/shared.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    assert_eq!(reply["result"], json!([]));
}

#[test]
fn public_client_preserves_quick_fix_valid_in_both_modules_loading_the_same_source() {
    let manifest = "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    let library =
        "pub mod left;\npub mod right;\npub fn run() { left::api::f(); right::api::f(); }\n";
    let left =
        "pub struct T;\nimpl T { pub fn touch(&self) {} }\n#[path = \"shared.rs\"]\npub mod api;\n";
    let right =
        "pub struct T;\nimpl T { pub fn touch(&self) {} }\n#[path = \"shared.rs\"]\npub mod api;\n";
    let shared = "pub fn f() { let mut t = super::T; t.touch(); }\n";
    let reply = quick_fix_reply_in(
        "quickfix-second-module-preserved",
        manifest,
        &[
            ("src/lib.rs", library),
            ("src/left.rs", left),
            ("src/right.rs", right),
            ("src/shared.rs", shared),
        ],
        "src/shared.rs",
    );
    assert!(reply.get("error").is_none(), "codeAction failed: {reply}");
    let actions = reply["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"].as_str(), Some("quickfix"));
    let edit = &actions[0]["edit"]["documentChanges"][0]["edits"][0];
    assert_eq!(edit["newText"].as_str(), Some(""));
    assert_eq!(
        edit["range"]["start"]["character"].as_u64(),
        Some(u64::try_from(shared.find("mut").unwrap()).unwrap())
    );
}

const FAKE_WORKER: &str = r#"#!/usr/bin/env python3
import json
import os
import struct
import sys
import time

role = sys.argv[2] if len(sys.argv) > 2 and sys.argv[1] == "--worker" else "unknown"
log_path = os.environ.get("CRABINARY_FAKE_ADAPTER_LOG", "")
block_path = os.environ.get("CRABINARY_FAKE_ADAPTER_BLOCK", "")
pid = os.getpid()


def record(event, query=None):
    if not log_path:
        return
    entry = {"event": event, "role": role, "pid": pid, "query": query}
    with open(log_path, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(entry, sort_keys=True) + "\n")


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
    return struct.unpack_from("<I", data, pos)[0], pos + 4


def take_u64(data, pos):
    return struct.unpack_from("<Q", data, pos)[0], pos + 8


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
        if role == "syntax" and query == 2:
            deadline = time.monotonic() + 20.0
            while block_path and os.path.exists(block_path) and time.monotonic() < deadline:
                time.sleep(0.02)
        send(struct.pack("<BQQBI", 2, request_id, generation, 1, 0) + struct.pack("<II", 4, 0))
    else:
        record("unknown", tag)
        sys.exit(2)
"#;
