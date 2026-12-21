use super::*;
use crate::adapter::{
    ExternalWorkerRequest, ExternalWorkerResponse, ReuseDecision, SavedDisk, SnapshotHash,
    TrustGrant, UnitId, WorkExplanationRecord, WorkspaceTrust,
};
use crate::cache::CachePolicyKind;
use crate::execution::inputs::Options;
use crate::execution::{
    CliCommand, CliOutcome, CliRequest, CoordinatorClient, CoordinatorKey, CoordinatorSubscription,
    execute_cli_command,
};
use crate::lsp::{Json, json_to_string, parse_json};
use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, WireWriter, read_frame, write_frame};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PACKAGE_MANIFEST: &str =
    "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";

const PACKAGE_LOCK: &str = "version = 4\n\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\n";

const GATE_BUILD_SCRIPT: &str = r#"fn main() {
    use std::{fs, io::{Read, Write}, os::unix::net::UnixStream, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = root.join(".crabinary-run");
    fs::create_dir_all(&run).unwrap();
    let pid = std::process::id().to_string();
    let append = |name: &str| {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(run.join(name))
            .unwrap();
        file.write_all(format!("{pid}\n").as_bytes()).unwrap();
    };
    append("started");
    let mut gate = UnixStream::connect(root.join("gate")).unwrap();
    let mut byte = [0u8; 1];
    gate.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [b'G']);
    append("finished");
    gate.write_all(b"K").unwrap();
    println!("cargo::rerun-if-changed=build.rs");
}"#;

const DRIVER_LIB: &str = r#"pub fn answer() -> i32 { 42 }

pub fn call_answer() -> i32 {
    answer()
}

pub fn local_total() -> i32 {
    let total = 40;
    total + 2
}
#[test]
fn writes_marker() {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open("driver_marker").unwrap();
    file.write_all(b"x").unwrap();
}
"#;

const DRIVER_MAIN: &str = "fn main() { println!(\"answer={}\", probe::answer()); }\n";

const WORKSPACE_ROOT_MANIFEST: &str =
    "[workspace]\nmembers = [\"corelib\", \"app\"]\nresolver = \"3\"\n";

const WORKSPACE_CORELIB_MANIFEST: &str =
    "[package]\nname = \"corelib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

const WORKSPACE_APP_MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncorelib = { path = \"../corelib\" }\n";

const WORKSPACE_LOCK: &str = "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"corelib\",\n]\n\n[[package]]\nname = \"corelib\"\nversion = \"0.1.0\"\n";

const DIFF_BUILD: &str = r#"fn main() {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open("build_marker").unwrap();
    file.write_all(b"b").unwrap();
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-env=PROBE_TAG=generated");
}
"#;

const DIFF_LIB: &str = r#"pub const TAG: &str = env!("PROBE_TAG");
pub fn answer() -> i32 { 42 }
#[test]
fn writes_marker() {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open("test_marker").unwrap();
    file.write_all(b"x").unwrap();
}
"#;

const DIFF_MAIN: &str = "fn main() { println!(\"{} {}\", probe::answer(), probe::TAG); }\n";

const CHECK_ARGS: &[&str] = &["check", "--locked", "--offline", "--target-dir", "target"];
const BUILD_ARGS: &[&str] = &["build", "--locked", "--offline", "--target-dir", "target"];
const RUN_ARGS: &[&str] = &["run", "--locked", "--offline", "--target-dir", "target"];
const TEST_ARGS: &[&str] = &[
    "test",
    "--locked",
    "--offline",
    "--target-dir",
    "target",
    "--lib",
];

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new() -> std::io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        private_test_store()?;
        let path = std::env::temp_dir().join(format!(
            "co-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path)?;
        let root = path.canonicalize()?;
        for name in ["home", "cache", "cargo-home", "store"] {
            fs::DirBuilder::new().mode(0o700).create(root.join(name))?;
        }
        Ok(Self { root })
    }

    fn workspace(&self, name: &str, files: &[(&str, &str)]) -> std::io::Result<PathBuf> {
        let root = self.root.join(name);
        for &(path, content) in files {
            let file = root.join(path);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(file, content)?;
        }
        fs::create_dir_all(root.join("src"))?;
        fs::canonicalize(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn spawn(mut command: Command) -> std::io::Result<Self> {
        command.process_group(0);
        Ok(Self {
            child: Some(command.spawn()?),
        })
    }

    fn child_mut(&mut self) -> std::result::Result<&mut Child, Box<dyn std::error::Error>> {
        self.child.as_mut().ok_or("child already reaped".into())
    }

    fn kill(&mut self) {
        {
            let Some(child) = self.child.as_mut() else {
                return;
            };
            if let Ok(raw) = i32::try_from(child.id())
                && let Some(pid) = rustix::process::Pid::from_raw(raw)
            {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
    }

    fn wait_timeout(
        &mut self,
        timeout: Duration,
    ) -> std::result::Result<ExitStatus, Box<dyn std::error::Error>> {
        let deadline = Instant::now() + timeout;
        loop {
            let waited = self.child_mut()?.try_wait()?;
            if let Some(status) = waited {
                self.child = None;
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(format!("process exceeded {timeout:?}").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let running = self
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        if running {
            self.kill();
        } else if let Some(child) = self.child.as_mut() {
            let _ = child.wait();
        }
    }
}

fn endpoint_paths(workspace: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    let root = fs::canonicalize(workspace)?;
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::temp_dir().join(format!("crabinary-{uid}"));
    let hash = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
    let socket = dir.join(format!("{}.sock", &hash[..16]));
    let lock = socket.with_extension("lock");
    Ok((socket, lock))
}

const INHERITED_TARGET_ENV: [&str; 3] = [
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
];

fn scrub_target_env(command: &mut Command) {
    for key in INHERITED_TARGET_ENV {
        command.env_remove(key);
    }
}

fn isolated_coordinator_key(
    request: &CliRequest,
) -> std::result::Result<CoordinatorKey, Box<dyn std::error::Error>> {
    let options = Options::parse_with_env(request, |name| {
        if INHERITED_TARGET_ENV.contains(&name) {
            None
        } else {
            std::env::var_os(name)
        }
    })?;
    let environment = std::env::vars_os().filter(|(name, _)| {
        !name
            .to_str()
            .is_some_and(|name| INHERITED_TARGET_ENV.contains(&name))
    });
    Ok(options.key_in(request, environment)?)
}

fn coordinator_command(cli: &Path, workspace: &Path) -> Command {
    let mut command = Command::new(cli);
    command
        .arg("--coordinator")
        .arg(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    scrub_target_env(&mut command);
    command
}

fn wait_coordinator_ready(guard: &mut ChildGuard, timeout: Duration) -> Test {
    let stdout = guard
        .child_mut()?
        .stdout
        .take()
        .ok_or("missing coordinator readiness pipe")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut byte = [0u8; 1];
        let result = stdout.read_exact(&mut byte).map(|()| byte[0]);
        let _ = tx.send(result);
    });
    let byte = rx
        .recv_timeout(timeout)
        .map_err(|_| "coordinator readiness timeout")?
        .map_err(|err| format!("coordinator readiness read failed: {err}"))?;
    if byte != b'\n' {
        return Err("unexpected coordinator readiness byte".into());
    }
    Ok(())
}

fn spawn_coordinator(
    cli: &Path,
    workspace: &Path,
    timeout: Duration,
) -> std::result::Result<(ChildGuard, UnixStream), Box<dyn std::error::Error>> {
    let mut guard = ChildGuard::spawn(coordinator_command(cli, workspace))?;
    let (socket, _) = endpoint_paths(workspace)?;
    let deadline = Instant::now() + timeout;
    let holder = loop {
        let error = match UnixStream::connect(&socket) {
            Ok(stream) => break stream,
            Err(error) => error,
        };
        if Instant::now() >= deadline {
            return Err(format!("coordinator did not bind: {error}").into());
        }
        if let Some(status) = guard.child_mut()?.try_wait()? {
            return Err(format!("coordinator exited before bind: {status:?}").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    wait_coordinator_ready(&mut guard, timeout)?;
    Ok((guard, holder))
}

fn wait_coordinator_cleanup(
    guard: &mut ChildGuard,
    socket: &Path,
    lock: &Path,
    timeout: Duration,
) -> Test {
    let status = guard.wait_timeout(timeout)?;
    assert!(status.success(), "coordinator exited with {status:?}");
    assert!(!socket.exists(), "coordinator socket survived shutdown");
    assert!(!lock.exists(), "coordinator lock survived shutdown");
    Ok(())
}

fn wait_endpoint_gone(workspace: &Path, timeout: Duration) -> Test {
    let (socket, lock) = endpoint_paths(workspace)?;
    let deadline = Instant::now() + timeout;
    while socket.exists() || lock.exists() {
        if Instant::now() >= deadline {
            return Err("coordinator endpoint survived its last client".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn wait_for_path(path: &Path, timeout: Duration) -> Test {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        if Instant::now() >= deadline {
            return Err(format!("{} did not appear", path.display()).into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn bare_request(workspace: &Path, command: CliCommand) -> CliRequest {
    CliRequest {
        command,
        workspace_root: workspace.to_owned(),
        args: Vec::new(),
        trust: WorkspaceTrust::Trusted(TrustGrant::full(workspace.to_owned())),
    }
}

fn poll_until(
    subscription: &mut CoordinatorSubscription,
    timeout: Option<Duration>,
) -> std::result::Result<CliOutcome, Box<dyn std::error::Error>> {
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    loop {
        if let Some(outcome) = subscription.poll_result(Duration::from_millis(50))? {
            return Ok(outcome);
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err("subscription result timed out".into());
        }
    }
}

fn isolated_check_request(workspace: &Path) -> CliRequest {
    let mut request = bare_request(workspace, CliCommand::Check);
    request.args = vec!["--target-dir".to_owned(), "target".to_owned()];
    request
}

fn observed_cold_check_timeout(
    scratch: &Scratch,
) -> std::result::Result<Duration, Box<dyn std::error::Error>> {
    let workspace = scratch.workspace(
        "observed-cold-check",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let request = isolated_check_request(&workspace);
    let started = Instant::now();
    let outcome = execute_cli_command(&request)?;
    let elapsed = started.elapsed();
    if outcome.exit_code != 0 {
        return Err(format!("observed cold check exited with {}", outcome.exit_code).into());
    }
    Ok(elapsed.saturating_mul(8).max(Duration::from_secs(120)))
}

fn prepend_toolchain_path(command: &mut Command, bin: &Path) {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let mut dirs = vec![bin.to_owned()];
    dirs.extend(std::env::split_paths(&path));
    if let Ok(joined) = std::env::join_paths(dirs) {
        command.env("PATH", joined);
    }
}

fn offline_env(command: &mut Command, scratch: &Scratch, cli: &Path, adapter: &Path) {
    command
        .env("HOME", scratch.root.join("home"))
        .env("XDG_CACHE_HOME", scratch.root.join("cache"))
        .env("CARGO_HOME", scratch.root.join("cargo-home"))
        .env("CRABINARY_STORE_DIR", scratch.root.join("store"))
        .env("CARGO_NET_OFFLINE", "true")
        .env("CRABINARY_BIN", cli)
        .env("CRABINARY_ADAPTER_BIN", adapter);
    scrub_target_env(command);
    command
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
    if let Some(bin) = Path::new(env!("CARGO")).parent() {
        let rustc = bin.join("rustc");
        if rustc.is_file() {
            command.env("RUSTC", rustc);
        }
        let rustdoc = bin.join("rustdoc");
        if rustdoc.is_file() {
            command.env("RUSTDOC", rustdoc);
        }
        prepend_toolchain_path(command, bin);
    }
}

fn tool_command(
    program: &Path,
    args: &[&str],
    workspace: &Path,
    scratch: &Scratch,
    cli: &Path,
    adapter: &Path,
) -> Command {
    let mut command = Command::new(program);
    command.args(args).current_dir(workspace);
    offline_env(&mut command, scratch, cli, adapter);
    command
}

fn run_command(
    mut command: Command,
    timeout: Duration,
) -> std::result::Result<(ExitStatus, Vec<u8>), Box<dyn std::error::Error>> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut guard = ChildGuard::spawn(command)?;
    let stdout = guard
        .child_mut()?
        .stdout
        .take()
        .ok_or("missing child stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut data = Vec::new();
        let result = stdout.read_to_end(&mut data);
        let _ = tx.send(result.map(|_| data));
    });
    let status = guard.wait_timeout(timeout)?;
    let output = rx
        .recv_timeout(timeout)
        .map_err(|_| "child stdout timeout")?
        .map_err(|err| format!("child stdout read failed: {err}"))?;
    Ok((status, output))
}

fn accept_gate(
    listener: &UnixListener,
    timeout: Duration,
) -> std::result::Result<UnixStream, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_read_timeout(Some(timeout))?;
                return Ok(stream);
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() >= deadline =>
            {
                return Err(format!("gate accept timed out after {} s", timeout.as_secs()).into());
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(format!("gate accept failed: {err}").into()),
        }
    }
}

fn editor_worker_command(cli: &Path, workspace: &Path) -> Command {
    let mut command = Command::new(cli);
    command
        .args(["--worker", "external"])
        .current_dir(workspace)
        .env("CRABINARY_LSP_TRUSTED_ROOT", workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    scrub_target_env(&mut command);
    command
}

fn send_external_check(guard: &mut ChildGuard, file: &Path) -> Test {
    let path = file.to_str().ok_or("non-UTF-8 file path")?;
    let stdin = guard
        .child_mut()?
        .stdin
        .as_mut()
        .ok_or("missing editor stdin")?;
    let mut payload = Vec::new();
    {
        let mut writer = WireWriter::new(&mut payload);
        writer.write_u8(4);
        writer.write_str(path)?;
    }
    write_frame(stdin, &payload)?;
    Ok(())
}

fn assert_subscription_surface(sub: &CoordinatorSubscription) {
    let clone = sub.clone();
    assert_eq!(sub, &clone);
    assert!(format!("{sub:?}").contains("CoordinatorSubscription"));
    let CoordinatorSubscription {
        request_id,
        unit_id,
        ..
    } = clone;
    assert_eq!(request_id, sub.request_id);
    assert_eq!(unit_id, sub.unit_id);
}

fn subscribe_checked(
    client: &CoordinatorClient,
    key: &CoordinatorKey,
    args: &[String],
    timeout: Duration,
) -> std::result::Result<u64, Box<dyn std::error::Error>> {
    let subscription = client.subscribe_check(key.clone(), args)?;
    let request_id = subscription.request_id;
    assert_subscription_surface(&subscription);
    let mut subscription = subscription;
    let outcome = poll_until(&mut subscription, Some(timeout))?;
    assert_eq!(outcome.exit_code, 0);
    if outcome.explanations.is_empty() {
        return Err("subscription returned no explanations".into());
    }
    assert!(
        outcome
            .explanations
            .iter()
            .all(|record| record.request_id == request_id)
    );
    Ok(request_id)
}

#[test]
fn editor_external_check_disconnect_preserves_terminal_saved_check() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn saved() -> u32 { 42 }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let mut editor = ChildGuard::spawn(editor_worker_command(&cli, &workspace))?;
    send_external_check(&mut editor, &workspace.join("src/lib.rs"))?;
    let mut gate = accept_gate(&listener, result_timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = bare_request(&workspace, CliCommand::Check);
    let key = isolated_coordinator_key(&request)?;
    let mut terminal = client.subscribe_check(key, &request.args)?;
    let request_id = terminal.request_id;
    drop(holder);
    assert_subscription_surface(&terminal);
    editor.kill();
    assert!(terminal.poll_result(Duration::from_millis(50))?.is_none());
    assert!(!workspace.join(".crabinary-run/finished").exists());
    gate.write_all(b"G")?;
    let mut ack = [0u8; 1];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let outcome = poll_until(&mut terminal, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    assert!(
        outcome
            .explanations
            .iter()
            .all(|record| record.request_id == request_id)
    );
    assert!(
        outcome
            .explanations
            .iter()
            .any(|record| record.decision == ReuseDecision::SharedActiveTask)
    );
    let started = fs::read_to_string(workspace.join(".crabinary-run/started"))?;
    let finished = fs::read_to_string(workspace.join(".crabinary-run/finished"))?;
    assert_eq!(started, finished);
    assert_eq!(started.lines().count(), 1);
    drop(terminal);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)?;
    Ok(())
}

#[test]
fn coordinator_process_exits_and_removes_socket_and_lock_after_last_client() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    assert!(socket.exists(), "coordinator socket missing while live");
    assert!(lock.exists(), "coordinator lock missing while live");
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    assert_eq!(client.workspace_root(), workspace.as_path());
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let subscription = client.subscribe_check(key, &request.args)?;
    let mut clone = subscription.clone();
    assert_subscription_surface(&subscription);
    drop(subscription);
    drop(holder);
    let outcome = poll_until(&mut clone, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    drop(clone);
    drop(client);
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)?;
    Ok(())
}

#[test]
fn coordinator_waits_past_old_idle_window_for_first_client_and_completes_check() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let mut coordinator = ChildGuard::spawn(coordinator_command(&cli, &workspace))?;
    wait_coordinator_ready(&mut coordinator, result_timeout)?;
    std::thread::sleep(Duration::from_millis(700));
    assert!(
        coordinator.child_mut()?.try_wait()?.is_none(),
        "coordinator exited before first client"
    );
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    assert_eq!(client.workspace_root(), workspace.as_path());
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut subscription = client.subscribe_check(key, &request.args)?;
    let outcome = poll_until(&mut subscription, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    drop(subscription);
    drop(client);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)?;
    Ok(())
}

#[test]
fn isolated_public_client_saved_check_preserves_result_and_disk_identity() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    std::thread::scope(|scope| -> Test {
        let (release, until) = mpsc::sync_channel(0);
        let path = &socket;
        let keep_alive = scope
            .spawn(move || crate::execution::coordinator::test_hold_endpoint(path, holder, &until));
        let result = check_saved_disk_identity(&workspace, result_timeout);
        assert!(
            coordinator.child_mut()?.try_wait()?.is_none(),
            "coordinator exited while the client was held"
        );
        drop(release);
        keep_alive.join().map_err(|_| "holder panicked")??;
        result
    })?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)
}

fn check_saved_disk_identity(workspace: &Path, result_timeout: Duration) -> Test {
    let client = CoordinatorClient::connect_or_start(workspace)?;
    assert_eq!(client.workspace_root(), workspace);
    let request = isolated_check_request(workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut untrusted = key.clone();
    untrusted.trust = WorkspaceTrust::Untrusted;
    assert!(client.subscribe_check(untrusted, &request.args).is_err());
    let mut stale = key.clone();
    stale.snapshot = SavedDisk(SnapshotHash::ZERO);
    assert!(client.subscribe_check(stale, &request.args).is_err());
    let first_id = subscribe_checked(&client, &key, &request.args, result_timeout)?;
    assert_eq!(isolated_coordinator_key(&request)?, key);
    let second_id = subscribe_checked(&client, &key, &request.args, result_timeout)?;
    assert_ne!(first_id, second_id);
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn changed() -> i32 { 7 }\n",
    )?;
    assert!(client.subscribe_check(key.clone(), &request.args).is_err());
    let changed_key = isolated_coordinator_key(&request)?;
    assert_ne!(changed_key, key);
    let changed_id = subscribe_checked(&client, &changed_key, &request.args, result_timeout)?;
    assert_ne!(changed_id, first_id);
    Ok(())
}

fn run_cli(
    scratch: &Scratch,
    workspace: &Path,
    cli: &Path,
    adapter: &Path,
    args: &[&str],
    timeout: Duration,
) -> std::result::Result<(ExitStatus, Vec<u8>), Box<dyn std::error::Error>> {
    let command = tool_command(cli, args, workspace, scratch, cli, adapter);
    run_command(command, timeout)
}

fn driver_cli_requests(
    scratch: &Scratch,
    workspace: &Path,
    cli: &Path,
    adapter: &Path,
    timeout: Duration,
) -> Test {
    let (status, _) = run_cli(scratch, workspace, cli, adapter, CHECK_ARGS, timeout)?;
    assert!(status.success());
    assert!(!workspace.join("target/debug/probe").exists());
    let (status, _) = run_cli(scratch, workspace, cli, adapter, BUILD_ARGS, timeout)?;
    assert!(status.success());
    let built = workspace.join("target/debug/probe");
    assert!(built.is_file());
    let (status, stdout) = run_cli(scratch, workspace, cli, adapter, RUN_ARGS, timeout)?;
    assert!(status.success());
    assert_eq!(String::from_utf8(stdout)?, "answer=42\n");
    let direct = Command::new(&built).output()?;
    assert!(direct.status.success());
    assert_eq!(String::from_utf8(direct.stdout)?, "answer=42\n");
    let (status, _) = run_cli(scratch, workspace, cli, adapter, TEST_ARGS, timeout)?;
    assert!(status.success());
    assert_eq!(fs::read_to_string(workspace.join("driver_marker"))?, "x");
    Ok(())
}

fn external_worker_port(scratch: &Scratch, cli: &Path, adapter: &Path, timeout: Duration) -> Test {
    let mut command = Command::new(cli);
    command.args(["--worker", "external"]);
    offline_env(&mut command, scratch, cli, adapter);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut guard = ChildGuard::spawn(command)?;
    let mut payload = Vec::new();
    ExternalWorkerRequest::Shutdown.encode(&mut WireWriter::new(&mut payload))?;
    {
        let stdin = guard
            .child_mut()?
            .stdin
            .as_mut()
            .ok_or("missing external stdin")?;
        write_frame(stdin, &payload)?;
    }
    let response = {
        let stdout = guard
            .child_mut()?
            .stdout
            .as_mut()
            .ok_or("missing external stdout")?;
        let mut buf = Vec::new();
        let frame = read_frame(stdout, &mut buf, DEFAULT_MAX_FRAME_BYTES)?
            .ok_or("external worker closed before reply")?;
        ExternalWorkerResponse::decode(&mut WireReader::new(frame))?
    };
    assert!(matches!(response, ExternalWorkerResponse::ShutdownAck));
    let status = guard.wait_timeout(timeout)?;
    assert!(status.success());
    Ok(())
}

fn compiler_worker_port(
    scratch: &Scratch,
    cli: &Path,
    adapter: &Path,
    role: &str,
    timeout: Duration,
) -> Test {
    let mut command = Command::new(cli);
    command.args(["--worker", role]);
    offline_env(&mut command, scratch, cli, adapter);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut guard = ChildGuard::spawn(command)?;
    let status = guard.wait_timeout(timeout)?;
    assert!(status.success());
    Ok(())
}

struct LspChild {
    guard: ChildGuard,
    input: Option<ChildStdin>,
    frames: mpsc::Receiver<Json>,
    timeout: Duration,
}

fn shutdown_message(id: i64) -> Json {
    Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("id", Json::from(id)),
        ("method", Json::from("shutdown")),
        ("params", Json::Null),
    ])
}

fn exit_notification() -> Json {
    Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("method", Json::from("exit")),
        ("params", Json::Null),
    ])
}

fn initialize_message(uri: &str, capabilities: Json) -> Json {
    Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("id", Json::from(1_i64)),
        ("method", Json::from("initialize")),
        (
            "params",
            Json::object([
                ("processId", Json::Null),
                ("rootUri", Json::from(uri)),
                ("capabilities", capabilities),
                (
                    "initializationOptions",
                    Json::object([
                        ("trusted", Json::from(true)),
                        ("checkOnSave", Json::from(false)),
                    ]),
                ),
            ]),
        ),
    ])
}

impl LspChild {
    fn spawn(
        mut command: Command,
        timeout: Duration,
    ) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut guard = ChildGuard::spawn(command)?;
        let input = guard.child_mut()?.stdin.take().ok_or("missing lsp stdin")?;
        let output = guard
            .child_mut()?
            .stdout
            .take()
            .ok_or("missing lsp stdout")?;
        let (tx, frames) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = pump_lsp(output, &tx);
        });
        Ok(Self {
            guard,
            input: Some(input),
            frames,
            timeout,
        })
    }

    fn send(&mut self, message: &Json) -> Test {
        let body = json_to_string(message);
        let input = self.input.as_mut().ok_or("lsp input closed")?;
        input.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())?;
        input.write_all(body.as_bytes())?;
        input.flush()?;
        Ok(())
    }

    fn receive(&self, id: i64) -> std::result::Result<Json, Box<dyn std::error::Error>> {
        self.receive_until(id, Instant::now() + self.timeout, [])
    }

    fn receive_until(
        &self,
        id: i64,
        deadline: Instant,
        cancellations: impl IntoIterator<Item = i64>,
    ) -> std::result::Result<Json, Box<dyn std::error::Error>> {
        let mut pending = cancellations.into_iter().collect::<BTreeSet<_>>();
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| format!("lsp response timeout for id {id}"))?;
            let message = self
                .frames
                .recv_timeout(left)
                .map_err(|err| format!("lsp response for id {id}: {err}"))?;
            let Some(actual) = message.get("id") else {
                continue;
            };
            if actual.as_i64() == Some(id) {
                assert!(pending.is_empty(), "missing cancellations: {pending:?}");
                return Ok(message);
            }
            assert!(
                actual.as_i64().is_some_and(|n| pending.remove(&n)),
                "waiting for id {id}, unexpected response: {message:?}"
            );
            assert_eq!(lsp_error_code(&message), Some(-32_800), "{message:?}");
        }
    }

    fn wait_method(
        &mut self,
        method: &str,
    ) -> std::result::Result<Json, Box<dyn std::error::Error>> {
        let timeout = self.timeout;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or("lsp notification timeout")?;
            let message = self
                .frames
                .recv_timeout(left)
                .map_err(|_| "lsp notification timeout")?;
            assert!(
                message.get("id").is_none(),
                "unexpected response: {message:?}"
            );
            if message.get("method").and_then(|value| value.as_str()) == Some(method) {
                return Ok(message);
            }
        }
    }

    fn finish(mut self, cancellations: impl IntoIterator<Item = i64>) -> Test {
        self.send(&shutdown_message(3))?;
        let reply = self.receive_until(3, Instant::now() + self.timeout, cancellations)?;
        assert!(reply.get("error").is_none(), "lsp shutdown failed");
        self.send(&exit_notification())?;
        self.input = None;
        let status = self.guard.wait_timeout(self.timeout)?;
        assert!(status.success(), "lsp exited with {status:?}");
        Ok(())
    }
}

impl Drop for LspChild {
    fn drop(&mut self) {
        if self.input.is_some() {
            let _ = self.send(&shutdown_message(9000));
            let _ = self.send(&exit_notification());
            self.input = None;
            if self.guard.wait_timeout(self.timeout).is_err() {
                self.guard.kill();
            }
        }
    }
}

fn pump_lsp(
    output: ChildStdout,
    tx: &mpsc::Sender<Json>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut reader = BufReader::new(output);
    loop {
        let mut length: Option<usize> = None;
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                return Ok(());
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = Some(value.trim().parse::<usize>()?);
            }
        }
        let size = length.ok_or("lsp frame missing Content-Length")?;
        let mut body = vec![0u8; size];
        reader.read_exact(&mut body)?;
        let body = std::str::from_utf8(&body).map_err(|err| format!("lsp json: {err}"))?;
        let message = parse_json(body).map_err(|err| format!("lsp json: {err}"))?;
        if tx.send(message).is_err() {
            return Ok(());
        }
    }
}

fn position_of(source: &str, needle: &str, offset: usize) -> Json {
    let index = source.find(needle).unwrap() + offset;
    let before = &source[..index];
    let line = before.matches('\n').count();
    let character = before
        .rsplit('\n')
        .next()
        .map_or(0, |text| text.chars().count());
    Json::object([
        ("line", Json::from(i64::try_from(line).unwrap())),
        ("character", Json::from(i64::try_from(character).unwrap())),
    ])
}

fn lsp_error_code(message: &Json) -> Option<i64> {
    message.get("error")?.get("code")?.as_i64()
}

fn start_line(value: &Json) -> Option<i64> {
    value.get("range")?.get("start")?.get("line")?.as_i64()
}

fn lsp_query(
    lsp: &mut LspChild,
    id: i64,
    method: &str,
    uri: &str,
    position: &Json,
) -> std::result::Result<Json, Box<dyn std::error::Error>> {
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("id", Json::from(id)),
        ("method", Json::from(method)),
        (
            "params",
            Json::object([
                ("textDocument", Json::object([("uri", Json::from(uri))])),
                ("position", position.clone()),
            ]),
        ),
    ]))?;
    let reply = lsp.receive(id)?;
    assert!(reply.get("error").is_none(), "{method} failed: {reply:?}");
    Ok(reply)
}

fn lsp_typed_queries(lsp: &mut LspChild, uri: &str, main_uri: &str, source: &str) -> Test {
    let call = position_of(source, "    answer()", 4);
    let definition = lsp_query(lsp, 4, "textDocument/definition", uri, &call)?;
    let locations = definition
        .get("result")
        .and_then(|value| value.as_array())
        .ok_or("missing definition locations")?;
    assert_ne!(*locations, [] as [Json; 0]);
    assert!(
        locations
            .iter()
            .all(|location| location.get("uri").and_then(|value| value.as_str()) == Some(uri))
    );
    assert!(
        locations
            .iter()
            .any(|location| start_line(location) == Some(0))
    );
    let hover = lsp_query(lsp, 5, "textDocument/hover", uri, &call)?;
    let contents = hover
        .get("result")
        .and_then(|value| value.get("contents"))
        .and_then(|value| value.get("value"))
        .and_then(|value| value.as_str())
        .ok_or("missing hover contents")?;
    assert!(contents.contains("answer"), "hover contents: {contents}");
    let completion_position = position_of(source, "    total + 2", 9);
    let completion = lsp_query(lsp, 6, "textDocument/completion", uri, &completion_position)?;
    let items = completion
        .get("result")
        .and_then(|value| value.get("items"))
        .and_then(|value| value.as_array())
        .ok_or("missing completion items")?;
    assert!(
        items
            .iter()
            .any(|item| item.get("label").and_then(|value| value.as_str()) == Some("total"))
    );
    let declaration = position_of(source, "pub fn answer", 7);
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("id", Json::from(7_i64)),
        ("method", Json::from("textDocument/references")),
        (
            "params",
            Json::object([
                ("textDocument", Json::object([("uri", Json::from(uri))])),
                ("position", declaration),
                (
                    "context",
                    Json::object([("includeDeclaration", Json::from(true))]),
                ),
            ]),
        ),
    ]))?;
    let references = lsp.receive(7)?;
    assert!(references.get("error").is_none());
    let locations = references
        .get("result")
        .and_then(|value| value.as_array())
        .ok_or("missing reference locations")?;
    assert!(locations.len() >= 3, "references: {references:?}");
    for (file, line, character) in [(uri, 0, 7), (uri, 3, 4), (main_uri, 0, 41)] {
        assert!(
            locations.iter().any(|location| {
                location.get("uri").and_then(Json::as_str) == Some(file)
                    && start_line(location) == Some(line)
                    && location
                        .get("range")
                        .and_then(|range| range.get("start"))
                        .and_then(|start| start.get("character"))
                        .and_then(Json::as_i64)
                        == Some(character)
            }),
            "missing {file}:{line}:{character} in {references:?}"
        );
    }
    Ok(())
}

fn lsp_port(
    scratch: &Scratch,
    cli: &Path,
    adapter: &Path,
    workspace: &Path,
    timeout: Duration,
) -> Test {
    let mut command = Command::new(cli);
    command.arg("lsp").current_dir(workspace);
    offline_env(&mut command, scratch, cli, adapter);
    let mut lsp = LspChild::spawn(command, timeout)?;
    let uri = format!("file://{}", workspace.display());
    let document_uri = format!("file://{}/src/lib.rs", workspace.display());
    let capabilities = parse_json(r#"{"general":{"positionEncodings":["utf-16"]}}"#)?;
    lsp.send(&initialize_message(&uri, capabilities))?;
    let reply = lsp.receive(1)?;
    assert!(reply.get("error").is_none());
    assert!(
        reply
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .is_some()
    );
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("method", Json::from("initialized")),
        ("params", Json::object([])),
    ]))?;
    let text = fs::read_to_string(workspace.join("src/lib.rs"))?;
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("method", Json::from("textDocument/didOpen")),
        (
            "params",
            Json::object([(
                "textDocument",
                Json::object([
                    ("uri", Json::from(document_uri.as_str())),
                    ("languageId", Json::from("rust")),
                    ("version", Json::from(1_i64)),
                    ("text", Json::from(text.clone())),
                ]),
            )]),
        ),
    ]))?;
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("id", Json::from(2_i64)),
        ("method", Json::from("textDocument/documentSymbol")),
        (
            "params",
            Json::object([(
                "textDocument",
                Json::object([("uri", Json::from(document_uri.as_str()))]),
            )]),
        ),
    ]))?;
    let reply = lsp.receive(2)?;
    assert!(reply.get("error").is_none());
    let symbols = reply
        .get("result")
        .and_then(|value| value.as_array())
        .ok_or("missing document symbols")?;
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.get("name").and_then(|name| name.as_str()) == Some("answer"))
    );
    let main_uri = format!("{uri}/src/main.rs");
    lsp_typed_queries(&mut lsp, &document_uri, &main_uri, &text)?;
    lsp.finish([])
}

fn install_executable(target: &Path, contents: &str) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid executable path")
        })?;
    let temp = target.with_file_name(format!(
        "{file_name}.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&temp, contents)?;
    let result = Command::new("/usr/bin/install")
        .args(["-m", "0755"])
        .arg(&temp)
        .arg(target)
        .status()
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(format!(
                    "/usr/bin/install failed for {}",
                    target.display()
                )))
            }
        });
    let _ = fs::remove_file(&temp);
    result
}

fn lsp_capacity_port(
    scratch: &Scratch,
    cli: &Path,
    adapter: &Path,
    workspace: &Path,
    timeout: Duration,
) -> Test {
    let fake_bin = scratch.root.join("fakebin");
    fs::create_dir_all(&fake_bin)?;
    let rustfmt = fake_bin.join("rustfmt");
    install_executable(
        &rustfmt,
        "#!/bin/sh\ncat >/dev/null\nprintf started > .rustfmt-started\nkill -STOP $$\n",
    )?;
    let mut command = Command::new(cli);
    command.arg("lsp").current_dir(workspace);
    offline_env(&mut command, scratch, cli, adapter);
    prepend_toolchain_path(&mut command, &fake_bin);
    let mut lsp = LspChild::spawn(command, timeout)?;
    let uri = format!("file://{}", workspace.display());
    let document_uri = format!("file://{}/src/lib.rs", workspace.display());
    let capabilities = parse_json(
        r#"{
            "general":{"positionEncodings":["utf-16"]},
            "workspace":{"workspaceEdit":{"documentChanges":true}},
            "textDocument":{"codeAction":{"codeActionLiteralSupport":{
                "codeActionKind":{"valueSet":["quickfix","source.organizeImports"]}
            }}}
        }"#,
    )?;
    lsp.send(&initialize_message(&uri, capabilities))?;
    let reply = lsp.receive(1)?;
    assert!(reply.get("error").is_none());
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("method", Json::from("initialized")),
        ("params", Json::object([])),
    ]))?;
    let text = fs::read_to_string(workspace.join("src/lib.rs"))?;
    lsp.send(&Json::object([
        ("jsonrpc", Json::from("2.0")),
        ("method", Json::from("textDocument/didOpen")),
        (
            "params",
            Json::object([(
                "textDocument",
                Json::object([
                    ("uri", Json::from(document_uri.as_str())),
                    ("languageId", Json::from("rust")),
                    ("version", Json::from(1_i64)),
                    ("text", Json::from(text)),
                ]),
            )]),
        ),
    ]))?;
    lsp.wait_method("textDocument/publishDiagnostics")?;
    assert_formatting_capacity(lsp, workspace, &document_uri)
}

fn assert_formatting_capacity(mut lsp: LspChild, workspace: &Path, uri: &str) -> Test {
    let document = Json::object([("uri", Json::from(uri))]);
    let formatting = |id: i64| {
        Json::object([
            ("jsonrpc", Json::from("2.0")),
            ("id", Json::from(id)),
            ("method", Json::from("textDocument/formatting")),
            ("params", Json::object([("textDocument", document.clone())])),
        ])
    };
    let barrier_params = Json::object([
        ("textDocument", document.clone()),
        (
            "range",
            parse_json(r#"{"start":{"line":0,"character":0},"end":{"line":0,"character":0}}"#)?,
        ),
        (
            "context",
            parse_json(r#"{"diagnostics":[],"only":["source.organizeImports"]}"#)?,
        ),
    ]);
    lsp.send(&formatting(10))?;
    wait_for_path(&workspace.join(".rustfmt-started"), lsp.timeout)?;
    let deadline = Instant::now() + lsp.timeout;
    for batch in 0..16 {
        let first = 11 + batch * 16;
        for id in first..first + 16 {
            lsp.send(&formatting(id))?;
        }
        let barrier = 1000 + batch;
        lsp.send(&Json::object([
            ("jsonrpc", Json::from("2.0")),
            ("id", Json::from(barrier)),
            ("method", Json::from("textDocument/codeAction")),
            ("params", barrier_params.clone()),
        ]))?;
        let reply = lsp.receive_until(barrier, deadline, [])?;
        assert!(reply.get("error").is_none(), "{reply:?}");
        assert_eq!(reply.get("result"), Some(&Json::Array(vec![])), "{reply:?}");
    }
    lsp.send(&formatting(267))?;
    let overflow = lsp.receive_until(267, deadline, [])?;
    assert_eq!(lsp_error_code(&overflow), Some(-32_802), "{overflow:?}");
    assert_eq!(
        overflow
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Json::as_str),
        Some("request queue full")
    );
    lsp.finish(10..267)
}

#[test]
fn retained_cli_and_editor_driver_ports_run_under_frozen_offline_invocation() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "driver",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", DRIVER_LIB),
            ("src/main.rs", DRIVER_MAIN),
        ],
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let timeout = observed_cold_check_timeout(&scratch)?;
    driver_cli_requests(&scratch, &workspace, &cli, &adapter, timeout)?;
    wait_endpoint_gone(&workspace, timeout)?;
    let text = "a\r\nb";
    let index = crate::syntax::build_line_index(text)?;
    assert_eq!(index.line_count(), 2);
    assert_eq!(index.byte_offset(text, 1, 0), Some(3));
    assert_eq!(index.utf16_position(text, 4), Some((1, 1)));
    external_worker_port(&scratch, &cli, &adapter, timeout)?;
    compiler_worker_port(&scratch, &cli, &adapter, "syntax", timeout)?;
    compiler_worker_port(&scratch, &cli, &adapter, "semantic", timeout)?;
    lsp_port(&scratch, &cli, &adapter, &workspace, timeout)?;
    wait_endpoint_gone(&workspace, timeout)?;
    lsp_capacity_port(&scratch, &cli, &adapter, &workspace, timeout)?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct CliObservations {
    statuses: Vec<i32>,
    run_stdout: String,
    built_stdout: String,
    test_marker: Option<String>,
    build_marker: Option<String>,
    files: BTreeMap<String, Vec<u8>>,
}

fn collect_files(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() && entry.file_name() != "target" {
            collect_files(root, &path, out)?;
        } else if file_type.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| std::io::Error::other("strip workspace prefix"))?;
            out.insert(relative.to_string_lossy().into_owned(), fs::read(&path)?);
        }
    }
    Ok(())
}

fn workspace_files(root: &Path) -> std::io::Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    collect_files(root, root, &mut files)?;
    Ok(files)
}

fn diff_observations(
    tool: &Path,
    workspace: &Path,
    scratch: &Scratch,
    cli: &Path,
    adapter: &Path,
    timeout: Duration,
) -> std::result::Result<CliObservations, Box<dyn std::error::Error>> {
    let lock_before = fs::read(workspace.join("Cargo.lock"))?;
    let mut statuses = Vec::new();
    let (status, _) = run_command(
        tool_command(tool, CHECK_ARGS, workspace, scratch, cli, adapter),
        timeout,
    )?;
    statuses.push(status.code().unwrap_or(-1));
    let (status, _) = run_command(
        tool_command(tool, BUILD_ARGS, workspace, scratch, cli, adapter),
        timeout,
    )?;
    statuses.push(status.code().unwrap_or(-1));
    let built = workspace.join("target/debug/probe");
    let direct = Command::new(&built).output()?;
    assert!(direct.status.success());
    let built_stdout = String::from_utf8(direct.stdout)?;
    let (status, stdout) = run_command(
        tool_command(tool, RUN_ARGS, workspace, scratch, cli, adapter),
        timeout,
    )?;
    statuses.push(status.code().unwrap_or(-1));
    let run_stdout = String::from_utf8(stdout)?;
    let (status, _) = run_command(
        tool_command(tool, TEST_ARGS, workspace, scratch, cli, adapter),
        timeout,
    )?;
    statuses.push(status.code().unwrap_or(-1));
    let test_marker = fs::read_to_string(workspace.join("test_marker")).ok();
    let build_marker = fs::read_to_string(workspace.join("build_marker")).ok();
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn answer() -> i32 { \"wrong\" }\n",
    )?;
    let (status, _) = run_command(
        tool_command(tool, CHECK_ARGS, workspace, scratch, cli, adapter),
        timeout,
    )?;
    statuses.push(status.code().unwrap_or(-1));
    assert_eq!(fs::read(workspace.join("Cargo.lock"))?, lock_before);
    Ok(CliObservations {
        statuses,
        run_stdout,
        built_stdout,
        test_marker,
        build_marker,
        files: workspace_files(workspace)?,
    })
}

#[test]
fn cli_matches_reference_cargo_on_saved_requests_and_side_effects() -> Test {
    let scratch = Scratch::new()?;
    let files = [
        ("Cargo.toml", PACKAGE_MANIFEST),
        ("Cargo.lock", PACKAGE_LOCK),
        ("src/lib.rs", DIFF_LIB),
        ("src/main.rs", DIFF_MAIN),
        ("build.rs", DIFF_BUILD),
    ];
    let crab_workspace = scratch.workspace("crabinary", &files)?;
    let cargo_workspace = scratch.workspace("cargo", &files)?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let timeout = observed_cold_check_timeout(&scratch)?;
    let cargo = PathBuf::from(env!("CARGO"));
    let crab = diff_observations(&cli, &crab_workspace, &scratch, &cli, &adapter, timeout)?;
    wait_endpoint_gone(&crab_workspace, timeout)?;
    let reference = diff_observations(&cargo, &cargo_workspace, &scratch, &cli, &adapter, timeout)?;
    assert_eq!(crab, reference);
    Ok(())
}

fn coordinator_registrations(pid: u32) -> std::io::Result<BTreeMap<PathBuf, String>> {
    let dir = crate::execution::permit::default_dir();
    let mut registrations = BTreeMap::new();
    for entry in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let Ok(path) = fs::read_link(entry?.path()) else {
            continue;
        };
        if path.parent() == Some(dir.as_path())
            && path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"reg-"))
            && let Ok(value) = fs::read_to_string(&path)
        {
            registrations.insert(path, value.trim().to_owned());
        }
    }
    Ok(registrations)
}

fn wait_registration_release(pid: u32, removed: &Path, timeout: Duration) -> Test {
    let deadline = Instant::now() + timeout;
    while coordinator_registrations(pid)?.contains_key(removed) {
        if Instant::now() >= deadline {
            return Err("cancelled subscriber retained its host limit".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn workspace_explanation_file_does_not_split_a_saved_check() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "report",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, timeout)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut command = Command::new(cli);
    command.current_dir(&workspace).args([
        "check",
        "--target-dir=target",
        "--explain-file",
        "report.json",
    ]);
    scrub_target_env(&mut command);
    let mut terminal = ChildGuard::spawn(command)?;
    let mut gate = accept_gate(&listener, timeout)?;
    let report = workspace.join("report.json");
    assert!(!report.try_exists()?);
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut saved = client.subscribe_check(key, &request.args)?;
    gate.write_all(b"G")?;
    let mut ack = [0];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let outcome = poll_until(&mut saved, Some(timeout))?;
    assert_eq!(outcome.exit_code, 0);
    assert!(
        outcome
            .explanations
            .iter()
            .any(|record| record.decision == ReuseDecision::SharedActiveTask)
    );
    assert!(terminal.wait_timeout(timeout)?.success());
    let records = fs::read_to_string(report)?;
    let first = parse_json(records.lines().next().ok_or("empty report")?)?;
    assert!(first.get("stage").and_then(Json::as_str).is_some());
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn coordinated_check_warns_on_manifest_write_failure_without_corrupting_json() -> Test {
    use std::os::unix::fs::OpenOptionsExt;

    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "warning",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let timeout = Duration::from_secs(60);
    let store = crate::cache::GenerationStore::open(scratch.root.join("store"))?;
    let transaction = fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(store.root().join("transaction.lock"))?;
    transaction.try_lock_shared()?;
    let output = scratch.root.join("stdout");
    let errors = scratch.root.join("stderr");
    let mut command = tool_command(&cli, CHECK_ARGS, &workspace, &scratch, &cli, &adapter);
    command
        .arg("--message-format=json")
        .stdout(fs::File::create(&output)?)
        .stderr(fs::File::create(&errors)?);
    let mut terminal = ChildGuard::spawn(command)?;
    let staging = store.root().join("staging");
    let deadline = Instant::now() + timeout;
    let stage = loop {
        if let Some(entry) = fs::read_dir(&staging)?.next() {
            break entry?.path();
        }
        if terminal.child_mut()?.try_wait()?.is_some() || Instant::now() >= deadline {
            return Err(format!("no staged check: {}", fs::read_to_string(&errors)?).into());
        }
        std::thread::park_timeout(Duration::from_millis(5));
    };
    assert!(endpoint_paths(&workspace)?.0.exists());
    fs::create_dir(stage.join("manifest.tmp"))?;
    drop(transaction);
    let status = terminal.wait_timeout(timeout)?;
    let stderr = fs::read_to_string(errors)?;
    assert!(status.success(), "{stderr}");
    assert!(!stderr.contains("coordinator unavailable"), "{stderr}");
    assert!(
        stderr
            .lines()
            .any(|line| { line.contains("cache write failed") && line.contains("manifest.tmp") }),
        "{stderr}"
    );
    assert_successful_json_check(&output)?;
    wait_endpoint_gone(&workspace, timeout)
}

fn assert_successful_json_check(output: &Path) -> Test {
    let mut artifact = false;
    let mut finished = Vec::new();
    for line in fs::read_to_string(output)?.lines() {
        assert!(!line.contains("cache write failed") && !line.contains("script:"));
        let event = parse_json(line)?;
        match event.get("reason").and_then(Json::as_str) {
            Some("compiler-artifact") => {
                let file = event
                    .get("filenames")
                    .and_then(Json::as_array)
                    .and_then(|files| files.first())
                    .and_then(Json::as_str)
                    .ok_or("missing check output")?;
                assert!(fs::metadata(file)?.len() > 0);
                artifact = true;
            }
            Some("build-finished") => finished.push(event.get("success").and_then(Json::as_bool)),
            Some("compiler-message") => {}
            _ => return Err(format!("unexpected check output: {line}").into()),
        }
    }
    assert!(artifact);
    assert_eq!(finished, [Some(true)]);
    Ok(())
}

#[test]
fn oversized_failed_script_output_is_delivered_without_replay() -> Test {
    let scratch = Scratch::new()?;
    let script = r#"fn main() {
    use std::{fs, io::Write};
    let mut runs = fs::OpenOptions::new().create(true).append(true).open("runs").unwrap();
    runs.write_all(b"x").unwrap();
    if runs.metadata().unwrap().len() == 1 {
        let mut out = std::io::stdout().lock();
        for _ in 0..1024 {
            out.write_all(&[0xff; 65536]).unwrap();
        }
        out.write_all(b"end of generator output\n").unwrap();
        out.flush().unwrap();
        std::process::exit(1);
    }
}"#;
    let root = scratch.workspace(
        "long-output",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn f() {}"),
            ("build.rs", script),
        ],
    )?;
    let cli = cli_binary()?;
    let timeout = Duration::from_secs(60);
    let (mut coordinator, holder) = spawn_coordinator(&cli, &root, timeout)?;
    let errors = scratch.root.join("stderr");
    let mut command = Command::new(cli);
    command
        .current_dir(&root)
        .args(["check", "--target-dir=target"])
        .stderr(fs::File::create(&errors)?);
    scrub_target_env(&mut command);
    let status = ChildGuard::spawn(command)?.wait_timeout(timeout)?;
    assert_eq!(fs::read(root.join("runs"))?, b"x");
    assert_eq!(status.code(), Some(101));
    let bytes = fs::read(errors)?;
    let start = bytes
        .iter()
        .position(|&b| b == 0xff)
        .ok_or("missing script output")?;
    let (body, tail) = bytes[start..].split_at(DEFAULT_MAX_FRAME_BYTES);
    assert!(body.iter().all(|&b| b == 0xff));
    assert!(tail.starts_with(b"end of generator output\n"));
    drop(holder);
    let (socket, lock) = endpoint_paths(&root)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn editor_result_reassembles_chunked_output_frames() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let fake = FakeCoordinatorOutput::spawn(&workspace, 100_000, Some(7))?;
    let mut editor = fake_coordinator_subscription(&workspace)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        if let Some(result) = editor.poll_editor_result(Duration::from_millis(100))? {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for editor result"
        );
    };
    drop(editor);
    fake.finish()?;
    assert_eq!(result, (7, "y".repeat(100_000)));
    Ok(())
}

struct FakeCoordinatorOutput {
    socket: PathBuf,
    server: std::thread::JoinHandle<std::result::Result<(), String>>,
}

impl FakeCoordinatorOutput {
    fn spawn(
        workspace: &Path,
        output_len: usize,
        terminal_exit: Option<i32>,
    ) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        Self::spawn_output(workspace, output_len, terminal_exit, 0, Duration::ZERO)
    }

    fn spawn_output(
        workspace: &Path,
        output_len: usize,
        terminal_exit: Option<i32>,
        inline_len: usize,
        result_delay: Duration,
    ) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        let (socket, _) = endpoint_paths(workspace)?;
        let uid = rustix::process::geteuid().as_raw();
        let dir = std::env::temp_dir().join(format!("crabinary-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket)?;
        let server = std::thread::spawn(move || {
            serve_fake_coordinator_output(
                &listener,
                output_len,
                terminal_exit,
                inline_len,
                result_delay,
            )
        });
        Ok(Self { socket, server })
    }

    fn finish(self) -> Test {
        let server_result = self
            .server
            .join()
            .map_err(|_| "fake server thread panicked")?;
        let _ = fs::remove_file(&self.socket);
        server_result?;
        Ok(())
    }
}

fn serve_fake_coordinator_output(
    listener: &UnixListener,
    output_len: usize,
    terminal_exit: Option<i32>,
    inline_len: usize,
    result_delay: Duration,
) -> std::result::Result<(), String> {
    for _ in 0..3 {
        let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        let frame = read_frame(&mut stream, &mut buf, DEFAULT_MAX_FRAME_BYTES)
            .map_err(|e| e.to_string())?;
        if frame.is_none() {
            continue;
        }
        let mut header = Vec::new();
        let mut writer = WireWriter::new(&mut header);
        writer.write_u64(77);
        SnapshotHash::ZERO.encode(&mut writer);
        stream.write_all(&header).map_err(|e| e.to_string())?;
        let mut remaining = output_len;
        let block = vec![b'y'; 64 * 1024];
        while remaining > 0 {
            let chunk_len = remaining.min(block.len());
            let chunk = &block[..chunk_len];
            let write_result = stream
                .write_all(&[3])
                .map_err(|error| error.to_string())
                .and_then(|()| write_frame(&mut stream, chunk).map_err(|error| error.to_string()));
            if let Err(error) = write_result {
                if terminal_exit.is_none() {
                    return Ok(());
                }
                return Err(error);
            }
            remaining -= chunk_len;
        }
        if !result_delay.is_zero() {
            std::thread::sleep(result_delay);
        }
        if let Some(exit_code) = terminal_exit {
            let mut payload = Vec::new();
            let mut writer = WireWriter::new(&mut payload);
            writer.write_bool(true);
            writer.write_i32(exit_code);
            writer
                .write_str(&"y".repeat(inline_len))
                .map_err(|e| e.to_string())?;
            writer.write_str("").map_err(|e| e.to_string())?;
            let mut encoded = Vec::new();
            write_frame(&mut encoded, &payload).map_err(|e| e.to_string())?;
            stream.write_all(&[1]).map_err(|e| e.to_string())?;
            stream.write_all(&encoded).map_err(|e| e.to_string())?;
            return Ok(());
        }
        let mut byte = [0u8; 1];
        let _ = stream.read(&mut byte);
        return Ok(());
    }
    Err("no subscription connection".to_string())
}

fn fake_coordinator_subscription(
    workspace: &Path,
) -> std::result::Result<CoordinatorSubscription, Box<dyn std::error::Error>> {
    let client = CoordinatorClient::connect_or_start(workspace)?;
    let request = isolated_check_request(workspace);
    Ok(client.subscribe_request(isolated_coordinator_key(&request)?, &request)?)
}

fn editor_result_until(
    subscription: &mut CoordinatorSubscription,
) -> std::result::Result<(i32, String), crate::error::CrabinaryError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(result) = subscription.poll_editor_result(Duration::from_millis(100))? {
            return Ok(result);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for editor result"
        );
    }
}

#[test]
fn editor_result_rejects_chunked_output_over_external_frame_budget() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let limit = DEFAULT_MAX_FRAME_BYTES - 13;
    let fake = FakeCoordinatorOutput::spawn(&workspace, limit + 1024 * 1024, None)?;
    let mut editor = fake_coordinator_subscription(&workspace)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let outcome = loop {
        match editor.poll_editor_result(Duration::from_millis(100)) {
            Ok(Some(result)) => break Ok(result),
            Ok(None) => assert!(
                Instant::now() < deadline,
                "timed out waiting for editor result"
            ),
            Err(error) => break Err(error),
        }
    };
    drop(editor);
    fake.finish()?;
    let error = outcome.expect_err("editor result unexpectedly succeeded");
    match error {
        crate::error::CrabinaryError::WireLengthExceeded {
            length,
            limit: actual,
        } => {
            assert_eq!(actual, limit);
            assert!(length > limit);
            assert!(length <= limit + 64 * 1024);
        }
        other => panic!("unexpected editor result error: {other:?}"),
    }
    Ok(())
}

#[test]
fn editor_result_accepts_chunked_output_at_external_frame_budget() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let limit = DEFAULT_MAX_FRAME_BYTES - 13;
    let fake = FakeCoordinatorOutput::spawn(&workspace, limit, Some(7))?;
    let mut editor = fake_coordinator_subscription(&workspace)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let result = loop {
        if let Some(result) = editor.poll_editor_result(Duration::from_millis(100))? {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for editor result"
        );
    };
    drop(editor);
    fake.finish()?;
    assert_eq!(result.0, 7);
    assert_eq!(result.1.len(), limit);
    assert!(result.1.bytes().all(|byte| byte == b'y'));
    Ok(())
}

#[test]
fn cli_result_preserves_chunked_output_beyond_editor_frame_budget() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let limit = DEFAULT_MAX_FRAME_BYTES - 13;
    let fake = FakeCoordinatorOutput::spawn(&workspace, limit + 1, Some(7))?;
    let mut subscription = fake_coordinator_subscription(&workspace)?;
    let outcome = poll_until(&mut subscription, Some(Duration::from_secs(30)))?;
    drop(subscription);
    fake.finish()?;
    assert_eq!(outcome.exit_code, 7);
    Ok(())
}

#[test]
fn editor_result_rejects_output_accumulated_by_prior_cli_poll() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let limit = DEFAULT_MAX_FRAME_BYTES - 13;
    let fake = FakeCoordinatorOutput::spawn_output(
        &workspace,
        limit + 1,
        Some(7),
        0,
        Duration::from_secs(3),
    )?;
    let mut editor = fake_coordinator_subscription(&workspace)?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1500) {
        assert!(editor.poll_result(Duration::from_millis(100))?.is_none());
    }
    let outcome = editor_result_until(&mut editor);
    drop(editor);
    fake.finish()?;
    match outcome {
        Err(crate::error::CrabinaryError::WireLengthExceeded {
            length,
            limit: actual,
        }) => {
            assert_eq!(actual, limit);
            assert_eq!(length, limit + 1);
        }
        other => panic!("unexpected editor result outcome: {other:?}"),
    }
    Ok(())
}

#[test]
fn editor_result_rejects_mixed_output_over_external_frame_budget() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let limit = DEFAULT_MAX_FRAME_BYTES - 13;
    let fake = FakeCoordinatorOutput::spawn_output(&workspace, limit, Some(7), 1, Duration::ZERO)?;
    let mut editor = fake_coordinator_subscription(&workspace)?;
    let outcome = editor_result_until(&mut editor);
    drop(editor);
    fake.finish()?;
    match outcome {
        Err(crate::error::CrabinaryError::WireLengthExceeded {
            length,
            limit: actual,
        }) => {
            assert_eq!(actual, limit);
            assert_eq!(length, limit + 1);
        }
        other => panic!("unexpected editor result outcome: {other:?}"),
    }
    Ok(())
}

#[test]
fn editor_result_accepts_inline_output_at_external_frame_budget() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let limit = DEFAULT_MAX_FRAME_BYTES - 13;
    let fake = FakeCoordinatorOutput::spawn_output(&workspace, 0, Some(7), limit, Duration::ZERO)?;
    let mut editor = fake_coordinator_subscription(&workspace)?;
    let result = editor_result_until(&mut editor)?;
    drop(editor);
    fake.finish()?;
    assert_eq!(result.0, 7);
    assert_eq!(result.1.len(), limit);
    assert!(result.1.bytes().all(|byte| byte == b'y'));
    Ok(())
}

fn workspace_with_large_warnings(scratch: &Scratch) -> Result<PathBuf, Box<dyn std::error::Error>> {
    use std::fmt::Write as _;
    let huge = "x".repeat(9 * 1024 * 1024);
    let build_script = r#"fn main() {
    use std::{fs, io::Write, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("../runs"))
        .unwrap();
    file.write_all(b"x").unwrap();
    println!("cargo::rerun-if-changed=build.rs");
}
"#;
    let root = scratch.workspace("oversized-success", &[("m0/build.rs", build_script)])?;
    let source =
        format!("#[deprecated = \"{huge}\"]\npub fn old() {{}}\npub fn current() {{ old(); }}\n");
    let mut lock = String::from("version = 4\n\n");
    let mut manifest = String::from("[workspace]\nresolver = \"3\"\nmembers = [");
    for index in 0..8 {
        let name = format!("m{index}");
        write!(manifest, "\"{name}\",")?;
        writeln!(
            lock,
            "[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n"
        )?;
        let dir = root.join(&name);
        fs::create_dir_all(dir.join("src"))?;
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )?;
        fs::write(dir.join("src/lib.rs"), &source)?;
    }
    manifest.push_str("]\n");
    fs::write(root.join("Cargo.toml"), manifest)?;
    fs::write(root.join("Cargo.lock"), lock)?;
    Ok(root)
}

#[test]
fn oversized_successful_aggregate_output_is_delivered_without_replay() -> Test {
    let scratch = Scratch::new()?;
    let workspace = workspace_with_large_warnings(&scratch)?;
    let cli = cli_binary()?;
    let timeout = Duration::from_secs(180);
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, timeout)?;
    let output = scratch.root.join("stdout");
    let errors = scratch.root.join("stderr");
    let mut command = Command::new(cli);
    command
        .current_dir(&workspace)
        .args([
            "check",
            "--workspace",
            "--locked",
            "--offline",
            "--target-dir=target",
            "--message-format=json",
        ])
        .stdout(fs::File::create(&output)?)
        .stderr(fs::File::create(&errors)?);
    scrub_target_env(&mut command);
    let status = ChildGuard::spawn(command)?.wait_timeout(timeout)?;
    assert!(status.success(), "check exited with {status}");
    assert_eq!(fs::read(workspace.join("runs"))?, b"x");
    let stdout_len = fs::metadata(&output)?.len();
    assert!(
        stdout_len > DEFAULT_MAX_FRAME_BYTES as u64,
        "stdout len {stdout_len} did not exceed the frame limit"
    );
    let tail = {
        use std::io::{Read, Seek, SeekFrom};

        let mut file = fs::File::open(&output)?;
        let mut tail = Vec::new();
        file.seek(SeekFrom::Start(stdout_len.saturating_sub(64 * 1024)))?;
        file.read_to_end(&mut tail)?;
        tail
    };
    let tail = String::from_utf8_lossy(&tail);
    let mut build_finished = false;
    for line in tail.lines() {
        let Ok(event) = parse_json(line) else {
            continue;
        };
        if event.get("reason").and_then(Json::as_str) == Some("build-finished") {
            build_finished = event.get("success").and_then(Json::as_bool) == Some(true);
        }
    }
    assert!(
        build_finished,
        "stdout tail lacked a successful build-finished event"
    );
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn coordinated_check_preserves_raw_generator_stderr_only_for_the_terminal() -> Test {
    let scratch = Scratch::new()?;
    let script = r#"fn main() {
    use std::{io::{Read, Write}, os::unix::net::UnixStream, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut gate = UnixStream::connect(root.join("gate")).unwrap();
    std::io::stderr().write_all(b"script:\xff\x00\n").unwrap();
    gate.read_exact(&mut [0]).unwrap();
    gate.write_all(b"K").unwrap();
}"#;
    let workspace = scratch.workspace(
        "raw",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", script),
        ],
    )?;
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let timeout = Duration::from_secs(60);
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, timeout)?;
    let output = scratch.root.join("stdout");
    let errors = scratch.root.join("stderr");
    let mut command = Command::new(cli);
    command
        .current_dir(&workspace)
        .args(["check", "--target-dir=target", "--message-format=json"])
        .stdout(fs::File::create(&output)?)
        .stderr(fs::File::create(&errors)?);
    scrub_target_env(&mut command);
    let mut terminal = ChildGuard::spawn(command)?;
    let mut gate = accept_gate(&listener, timeout)?;
    let request = isolated_check_request(&workspace);
    let mut editor = CoordinatorClient::connect_or_start(&workspace)?
        .subscribe_request(isolated_coordinator_key(&request)?, &request)?;
    gate.write_all(b"G")?;
    let mut ack = [0];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let (status, diagnostics) = editor
        .poll_editor_result(timeout)?
        .ok_or("missing editor result")?;
    assert_eq!(status, 0);
    assert!(!diagnostics.contains("script:"));
    assert!(terminal.wait_timeout(timeout)?.success());
    let stderr = fs::read(errors)?;
    let marker = b"script:\xff\x00\n";
    assert_eq!(
        stderr
            .windows(marker.len())
            .filter(|w| *w == marker)
            .count(),
        1
    );
    assert_successful_json_check(&output)?;
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn json_check_shares_saved_work_without_sending_artifacts_to_the_editor() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "json",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { false }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, timeout)?;
    let output = scratch.root.join("stdout");
    let mut command = Command::new(cli);
    command
        .current_dir(&workspace)
        .args(["check", "--target-dir=target", "--message-format=json"])
        .stdout(fs::File::create(&output)?)
        .stderr(Stdio::null());
    scrub_target_env(&mut command);
    let mut terminal = ChildGuard::spawn(command)?;
    let mut gate = accept_gate(&listener, timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut saved = client.subscribe_check(key.clone(), &request.args)?;
    let mut editor = client.subscribe_request(key, &request)?;
    gate.write_all(b"G")?;
    let mut ack = [0];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let outcome = poll_until(&mut saved, Some(timeout))?;
    assert_eq!(outcome.exit_code, 101);
    assert!(
        outcome
            .explanations
            .iter()
            .any(|record| record.decision == ReuseDecision::SharedActiveTask)
    );
    let (status, diagnostics) = editor
        .poll_editor_result(timeout)?
        .ok_or("missing editor result")?;
    assert_eq!(status, 101);
    assert_eq!(terminal.wait_timeout(timeout)?.code(), Some(101));
    let stdout = fs::read_to_string(output)?;
    let mut messages = String::new();
    let mut artifact = false;
    let mut finished = Vec::new();
    for line in stdout.lines() {
        let event = parse_json(line)?;
        match event.get("reason").and_then(Json::as_str) {
            Some("compiler-artifact") => artifact = true,
            Some("compiler-message") => {
                messages.push_str(line);
                messages.push('\n');
            }
            Some("build-finished") => finished.push(event.get("success").and_then(Json::as_bool)),
            _ => return Err(format!("unexpected check output: {line}").into()),
        }
    }
    assert!(artifact);
    assert_eq!(finished, [Some(false)]);
    assert!(messages.contains("E0308"));
    assert_eq!(diagnostics, messages);
    assert_eq!(
        fs::read_to_string(workspace.join(".crabinary-run/started"))?
            .lines()
            .count(),
        1
    );
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn joined_limits_follow_live_sockets_and_editor_receives_compiler_diagnostics() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "joined",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { false }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli_binary()?, &workspace, timeout)?;
    let pid = coordinator.child_mut()?.id();
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut request = isolated_check_request(&workspace);
    request.args.push("-j2".into());
    let key = isolated_coordinator_key(&request)?;
    let first = client.subscribe_check(key.clone(), &request.args)?;
    let mut gate = accept_gate(&listener, timeout)?;
    let initial = coordinator_registrations(pid)?;
    assert_eq!(initial.len(), 1);
    let leader = initial.keys().next().ok_or("missing leader registration")?;
    let joined = client.subscribe_at(key.clone(), &request.args, &workspace, 1)?;
    let live = coordinator_registrations(pid)?;
    assert_eq!(live.len(), 2);
    let (subscriber, limit) = live
        .iter()
        .find(|(path, _)| *path != leader)
        .ok_or("missing joined registration")?;
    assert_eq!(limit, "1");
    joined.cancel()?;
    wait_registration_release(pid, subscriber, timeout)?;
    assert_eq!(coordinator_registrations(pid)?, initial);
    let mut editor = client.subscribe_at(key, &request.args, &workspace, 1)?;
    drop(first);
    wait_registration_release(pid, leader, timeout)?;
    let remaining = coordinator_registrations(pid)?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining.values().next().map(String::as_str), Some("1"));
    gate.write_all(b"G")?;
    let mut ack = [0; 1];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let (status, diagnostics) = editor
        .poll_editor_result(timeout)?
        .ok_or("missing diagnostics")?;
    assert_eq!(status, 101);
    let mut mismatch = false;
    for line in diagnostics.lines() {
        let event = parse_json(line)?;
        assert_eq!(
            event.get("reason").and_then(Json::as_str),
            Some("compiler-message")
        );
        mismatch |= event
            .get("message")
            .and_then(|v| v.get("code"))
            .and_then(|v| v.get("code"))
            .and_then(Json::as_str)
            == Some("E0308");
    }
    assert!(mismatch, "missing compiler type mismatch");
    assert!(coordinator_registrations(pid)?.is_empty());
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn public_subscriptions_identify_the_planned_implicit_member_roots() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "roots",
        &[
            ("Cargo.toml", WORKSPACE_ROOT_MANIFEST),
            ("Cargo.lock", WORKSPACE_LOCK),
            ("corelib/Cargo.toml", WORKSPACE_CORELIB_MANIFEST),
            ("corelib/src/lib.rs", "pub fn answer() -> u8 { 42 }\n"),
            ("app/Cargo.toml", WORKSPACE_APP_MANIFEST),
            (
                "app/src/main.rs",
                "fn main() { let _ = corelib::answer(); }\n",
            ),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let (mut coordinator, holder) = spawn_coordinator(&cli_binary()?, &workspace, timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut identities = Vec::new();
    for member in ["corelib", "app"] {
        let mut request = isolated_check_request(&workspace);
        request
            .args
            .extend(["--manifest-path".into(), format!("{member}/Cargo.toml")]);
        let key = isolated_coordinator_key(&request)?;
        let outputs = key.requested_outputs_hash;
        let mut subscription = client.subscribe_check(key, &request.args)?;
        let unit = subscription.unit_id;
        let result = poll_until(&mut subscription, Some(timeout))?;
        assert_eq!(result.exit_code, 0);
        assert!(result.explanations.iter().any(|record| {
            record.unit_id == unit && record.change_path.last().is_some_and(|name| name == member)
        }));
        identities.push((outputs, unit));
    }
    assert_ne!(identities[0].0, identities[1].0);
    assert_ne!(identities[0].1, identities[1].1);
    drop(holder);
    wait_endpoint_gone(&workspace, timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn implicit_member_check_does_not_run_the_healthy_workspace_root() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "member",
        &[
            (
                "Cargo.toml",
                "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\nmembers=['corelib']\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"corelib\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", "pub fn root() {}\n"),
            ("corelib/Cargo.toml", WORKSPACE_CORELIB_MANIFEST),
            ("corelib/src/lib.rs", "pub fn broken() -> u8 { false }\n"),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let (mut coordinator, holder) = spawn_coordinator(&cli_binary()?, &workspace, timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut request = bare_request(&workspace, CliCommand::Check);
    request.workspace_root = workspace.join("corelib/src");
    let key = isolated_coordinator_key(&request)?;
    let mut member = client.subscribe_request(key, &request)?;
    let outcome = poll_until(&mut member, Some(timeout))?;
    assert_eq!(outcome.exit_code, 101);
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn differing_inherited_build_environment_is_rejected_before_subscription() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "environment",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub const MODE: &str = env!(\"APP_MODE\");\n"),
        ],
    )?;
    let timeout = Duration::from_secs(10);
    let mut command = coordinator_command(&cli_binary()?, &workspace);
    command.env("APP_MODE", scratch.root.as_os_str());
    let mut coordinator = ChildGuard::spawn(command)?;
    wait_coordinator_ready(&mut coordinator, timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    assert!(matches!(
        client.subscribe_check(key, &request.args),
        Err(crate::error::CrabinaryError::InvalidInput { .. })
    ));
    assert!(!workspace.join("target").exists());
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn incomplete_clients_cannot_exhaust_unbounded_coordinator_threads() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace("bounded", &[("Cargo.toml", PACKAGE_MANIFEST)])?;
    let timeout = Duration::from_secs(10);
    let mut coordinator = ChildGuard::spawn(coordinator_command(&cli_binary()?, &workspace))?;
    wait_coordinator_ready(&mut coordinator, timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    let clients = (0..crate::execution::coordinator::MAX_WORKERS)
        .map(|_| UnixStream::connect(&socket))
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut excess = UnixStream::connect(&socket)?;
    excess.set_read_timeout(Some(timeout))?;
    assert_eq!(excess.read(&mut [0])?, 0);
    for mut client in &clients {
        client.set_nonblocking(true)?;
        assert!(matches!(
            client.read(&mut [0]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }
    (&clients[0]).write_all(&0_u32.to_le_bytes())?;
    drop(clients);
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn unread_large_diagnostics_do_not_pin_coordinator_leadership() -> Test {
    let scratch = Scratch::new()?;
    let source = format!("compile_error!(\"{}\");\n", "x".repeat(1024 * 1024));
    let workspace = scratch.workspace(
        "backpressure",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", &source),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let (mut coordinator, holder) = spawn_coordinator(&cli_binary()?, &workspace, timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut stalled = UnixStream::connect(&socket)?;
    stalled.set_read_timeout(Some(timeout))?;
    stalled.write_all(&subscription_request_frame(&key, &request.args)?)?;
    drop(holder);
    let mut header = [0; 45];
    stalled.read_exact(&mut header)?;
    assert_eq!(header[40], 1);
    let size = u32::from_le_bytes(header[41..].try_into()?);
    assert!(size > 1024 * 1024);
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)?;
    let mut partial = Vec::new();
    stalled.read_to_end(&mut partial)?;
    assert!(partial.len() < usize::try_from(size)?);
    Ok(())
}

#[test]
fn stalled_receiver_loses_chunked_message_transfer_slot() -> Test {
    let scratch = Scratch::new()?;
    let build_script = r#"fn main() {
    use std::io::Write;
    let mut stderr = std::io::stderr().lock();
    let chunk = [b'x'; 65536];
    for _ in 0..1024 {
        stderr.write_all(&chunk).unwrap();
    }
    stderr.flush().unwrap();
    println!("cargo::rerun-if-changed=build.rs");
}"#;
    let workspace = scratch.workspace(
        "chunked-backpressure",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", build_script),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let (mut coordinator, holder) = spawn_coordinator(&cli_binary()?, &workspace, timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut stalled = UnixStream::connect(&socket)?;
    stalled.set_read_timeout(Some(timeout))?;
    stalled.write_all(&subscription_request_frame(&key, &request.args)?)?;
    drop(holder);
    let mut header = [0; 45];
    stalled.read_exact(&mut header)?;
    assert_eq!(header[40], 2);
    let size = u32::from_le_bytes(header[41..].try_into()?);
    assert_eq!(size, 65536);
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)?;
    let mut partial = Vec::new();
    stalled.read_to_end(&mut partial)?;
    assert!(partial.len() < 64 * 1024 * 1024);
    Ok(())
}

#[test]
fn slow_active_receiver_completes_oversized_stderr_without_replay() -> Test {
    let scratch = Scratch::new()?;
    let script = r#"fn main() {
    use std::{fs, io::Write};
    let mut runs = fs::OpenOptions::new().create(true).append(true).open("runs").unwrap();
    runs.write_all(b"x").unwrap();
    let mut err = std::io::stderr().lock();
    for _ in 0..1024 {
        err.write_all(&[0xff; 65536]).unwrap();
    }
    err.write_all(b"end of generator output\n").unwrap();
    err.flush().unwrap();
}"#;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn f() {}"),
            ("build.rs", script),
        ],
    )?;
    let cli = cli_binary()?;
    let timeout = Duration::from_secs(120);
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, timeout)?;
    let mut command = Command::new(cli);
    command
        .current_dir(&workspace)
        .args(["check", "--target-dir=target"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    scrub_target_env(&mut command);
    let mut child = ChildGuard::spawn(command)?;
    let stderr = child
        .child_mut()?
        .stderr
        .take()
        .ok_or("missing child stderr")?;
    let reader = std::thread::spawn(move || {
        use std::io::Read as _;

        let mut stderr = stderr;
        let mut received = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        for _ in 0..1024 {
            if stderr.read_exact(&mut chunk).is_err() {
                return received;
            }
            received.extend_from_slice(&chunk);
            std::thread::sleep(Duration::from_millis(8));
        }
        let mut tail = [0u8; 24];
        if stderr.read_exact(&mut tail).is_ok() {
            received.extend_from_slice(&tail);
        }
        received
    });
    let status = child.wait_timeout(timeout)?;
    let received = reader.join().map_err(|_| "stderr reader panicked")?;
    assert_eq!(status.code(), Some(0));
    assert_eq!(fs::read(workspace.join("runs"))?, b"x");
    assert_eq!(
        received.len(),
        DEFAULT_MAX_FRAME_BYTES + b"end of generator output\n".len()
    );
    assert!(
        received[..DEFAULT_MAX_FRAME_BYTES]
            .iter()
            .all(|&b| b == 0xff)
    );
    assert!(received.ends_with(b"end of generator output\n"));
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, timeout)
}

#[test]
fn active_job_joins_only_matching_storage_policy_kind() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut first = client.subscribe_check_with_policy(
        key.clone(),
        &request.args,
        CachePolicyKind::CpuPerByte173,
    )?;
    let first_request_id = first.request_id;
    let mut gate = accept_gate(&listener, result_timeout)?;
    assert!(
        client
            .subscribe_check_with_policy(key.clone(), &request.args, CachePolicyKind::Fixed33)
            .is_err()
    );
    let joined_at = Instant::now();
    let mut second = client.subscribe_check_with_policy(
        key.clone(),
        &request.args,
        CachePolicyKind::CpuPerByte173,
    )?;
    assert_ne!(first_request_id, second.request_id);
    assert_ne!(first, second);
    let mut same_ids = second.clone();
    same_ids.request_id = first.request_id;
    assert_eq!(same_ids, first);
    same_ids.unit_id = crate::adapter::UnitId(SnapshotHash::ZERO);
    assert_ne!(same_ids, first);
    drop(same_ids);
    gate.write_all(b"G")?;
    let mut ack = [0u8; 1];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let first_outcome = poll_until(&mut first, Some(result_timeout))?;
    assert_eq!(first_outcome.exit_code, 0);
    let second_outcome = poll_until(&mut second, Some(result_timeout))?;
    assert_eq!(second_outcome.exit_code, 0);
    let (joined, work) = second_outcome
        .explanations
        .split_first()
        .ok_or("missing join")?;
    assert_eq!(joined.decision, ReuseDecision::SharedActiveTask);
    assert_eq!(joined.stage, "coordinator");
    assert_eq!(joined.additional_bytes, 0);
    assert!(joined.elapsed_time > Duration::ZERO && joined.elapsed_time <= joined_at.elapsed());
    assert!(joined.cpu_time <= joined.elapsed_time);
    assert_eq!(work.len(), first_outcome.explanations.len());
    for (observed, original) in work.iter().zip(&first_outcome.explanations) {
        assert_eq!(observed.cpu_time, original.cpu_time);
        assert_eq!(observed.elapsed_time, original.elapsed_time);
        assert_eq!(observed.additional_bytes, original.additional_bytes);
    }
    assert!(
        second_outcome
            .explanations
            .iter()
            .all(|record| record.request_id == second.request_id)
    );
    assert!(
        second_outcome
            .explanations
            .iter()
            .any(|record| record.decision == ReuseDecision::SharedActiveTask)
    );
    let started = fs::read_to_string(workspace.join(".crabinary-run/started"))?;
    let finished = fs::read_to_string(workspace.join(".crabinary-run/finished"))?;
    assert_eq!(started, finished);
    assert_eq!(started.lines().count(), 1);
    drop(first);
    drop(second);
    drop(client);
    drop(holder);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)?;
    Ok(())
}

#[test]
fn new_lock_owner_does_not_rebind_a_live_coordinator_socket() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace("live", &[])?;
    let (socket, lock) = crate::execution::coordinator::test_endpoint_paths(&workspace)?;
    let original = fs::File::create(&lock)?;
    original
        .try_lock()
        .map_err(|_| "cannot hold original lock")?;
    let listener = UnixListener::bind(&socket)?;
    let bound = fs::symlink_metadata(&socket)?;
    fs::remove_file(&lock)?;
    let replacement = fs::File::create_new(&lock)?;
    let mut contender = ChildGuard::spawn(coordinator_command(&cli_binary()?, &workspace))?;
    let timeout = Duration::from_secs(10);
    wait_coordinator_ready(&mut contender, timeout)?;
    let current = fs::symlink_metadata(&socket)?;
    assert_eq!((current.dev(), current.ino()), (bound.dev(), bound.ino()));
    assert!(contender.wait_timeout(timeout)?.success());
    listener.set_nonblocking(true)?;
    listener.accept()?;
    drop(replacement);
    fs::remove_file(socket)?;
    fs::remove_file(lock)?;
    Ok(())
}

#[test]
fn coordinator_cleanup_preserves_replaced_lock_path() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    let socket_meta = fs::metadata(&socket)?;
    drop(holder);
    let original = fs::metadata(&lock)?;
    fs::remove_file(&lock)?;
    let replacement = fs::File::options()
        .write(true)
        .create_new(true)
        .open(&lock)?;
    match replacement.try_lock() {
        Ok(()) => {}
        Err(_) => return Err("failed to lock replacement lock path".into()),
    }
    let replacement_meta = replacement.metadata()?;
    assert_ne!(original.ino(), replacement_meta.ino());
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut subscription = client.subscribe_check(key, &request.args)?;
    let outcome = poll_until(&mut subscription, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    drop(subscription);
    drop(client);
    let status = coordinator.wait_timeout(result_timeout)?;
    assert!(status.success(), "coordinator exited with {status:?}");
    assert!(
        socket.exists(),
        "coordinator removed socket after losing lock ownership"
    );
    let current_socket = fs::metadata(&socket)?;
    assert_eq!(current_socket.ino(), socket_meta.ino());
    assert_eq!(current_socket.dev(), socket_meta.dev());
    assert!(
        lock.exists(),
        "coordinator removed another holder's lock path"
    );
    let current = fs::metadata(&lock)?;
    assert_eq!(current.ino(), replacement_meta.ino());
    assert_eq!(current.dev(), replacement_meta.dev());
    drop(replacement);
    let _ = fs::remove_file(&socket);
    let _ = fs::remove_file(&lock);
    Ok(())
}

fn subscription_request_frame(
    key: &CoordinatorKey,
    args: &[String],
) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let WorkspaceTrust::Trusted(grant) = &key.trust else {
        return Err("untrusted coordinator key".into());
    };
    let mut payload = Vec::new();
    {
        let mut w = WireWriter::new(&mut payload);
        key.snapshot.0.encode(&mut w);
        key.config_id.0.encode(&mut w);
        key.requested_outputs_hash.encode(&mut w);
        w.write_bool(key.check_only);
        w.write_u8(grant.capabilities());
        w.write_str(
            grant
                .workspace_root
                .to_str()
                .ok_or("non-UTF-8 workspace root")?,
        )?;
        w.write_u8(CachePolicyKind::CpuPerByte173.as_tag());
        w.write_str("")?;
        w.write_u64(1);
        for arg in args {
            w.write_str(arg)?;
        }
    }
    let len = u32::try_from(payload.len()).map_err(|_| "request frame too large")?;
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&len.to_le_bytes());
    framed.extend_from_slice(&payload);
    Ok(framed)
}

#[test]
fn coordinator_cleanup_preserves_replacement_socket() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("build.rs", GATE_BUILD_SCRIPT),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let gate_listener = UnixListener::bind(workspace.join("gate"))?;
    gate_listener.set_nonblocking(true)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let (socket, lock) = endpoint_paths(&workspace)?;
    drop(holder);
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut subscription = client.subscribe_check(key, &request.args)?;
    let mut gate = accept_gate(&gate_listener, result_timeout)?;
    fs::remove_file(&socket)?;
    let replacement = UnixListener::bind(&socket)?;
    let replacement_meta = fs::symlink_metadata(&socket)?;
    fs::remove_file(&lock)?;
    let replacement_lock = fs::File::options()
        .write(true)
        .create_new(true)
        .open(&lock)?;
    replacement_lock
        .try_lock()
        .map_err(|_| "failed to lock replacement lock path")?;
    gate.write_all(b"G")?;
    let mut ack = [0u8; 1];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    let outcome = poll_until(&mut subscription, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    drop(subscription);
    drop(client);
    let status = coordinator.wait_timeout(result_timeout)?;
    assert!(status.success(), "coordinator exited with {status:?}");
    assert!(socket.exists(), "coordinator removed replacement socket");
    let current = fs::symlink_metadata(&socket)?;
    assert_eq!(current.ino(), replacement_meta.ino());
    assert_eq!(current.dev(), replacement_meta.dev());
    assert!(lock.exists(), "coordinator removed replacement lock");
    drop(replacement);
    drop(replacement_lock);
    let _ = fs::remove_file(&socket);
    let _ = fs::remove_file(&lock);
    Ok(())
}

#[test]
fn claim_lock_reclaims_released_lock_before_socket_bind() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let (socket, lock_path) = crate::execution::coordinator::test_endpoint_paths(&workspace)?;
    let holder = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    holder
        .try_lock()
        .map_err(|_| "failed to hold coordinator lock")?;
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let claim_workspace = workspace.clone();
    let handle = std::thread::spawn(move || -> std::result::Result<bool, String> {
        crate::execution::coordinator::install_wait_hook(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        crate::execution::coordinator::test_claim_lock(&claim_workspace)
            .map_err(|err| err.to_string())
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "coordinator waiter never entered startup wait")?;
    drop(holder);
    release_tx.send(()).map_err(|_| "wait hook dropped")?;
    let leader = handle.join().map_err(|_| "claim thread panicked")??;
    assert!(leader, "released coordinator lock was not reclaimed");
    let _ = fs::remove_file(&socket);
    let _ = fs::remove_file(&lock_path);
    Ok(())
}

#[test]
fn idle_exit_serves_queued_connection_before_closing_listener() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let request = isolated_check_request(&workspace);
    let key = crate::execution::coordinator_key(&request)?;
    let frame = subscription_request_frame(&key, &request.args)?;
    let (socket, lock) = crate::execution::coordinator::test_endpoint_paths(&workspace)?;
    let (queued_tx, queued_rx) = mpsc::sync_channel(1);
    let hook_socket = socket.clone();
    let runner_workspace = workspace.clone();
    let (done_tx, done_rx) = mpsc::channel::<std::result::Result<(), String>>();
    std::thread::spawn(move || -> std::result::Result<(), String> {
        crate::execution::coordinator::install_idle_exit_hook(move || {
            let mut stream = UnixStream::connect(&hook_socket).expect("connect queued idle client");
            stream.write_all(&frame).expect("write queued request");
            let pending = UnixStream::connect(&hook_socket).expect("connect pending idle client");
            queued_tx
                .send((stream, pending))
                .expect("queue idle clients");
        });
        let result =
            crate::execution::run_coordinator(&runner_workspace).map_err(|err| err.to_string());
        let _ = done_tx.send(result);
        Ok(())
    });
    wait_for_path(&socket, result_timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut first = client.subscribe_check(key, &request.args)?;
    let first_outcome = poll_until(&mut first, Some(result_timeout))?;
    assert_eq!(first_outcome.exit_code, 0);
    drop(first);
    drop(client);
    let (mut stream, pending) = queued_rx.recv_timeout(result_timeout)?;
    stream.set_read_timeout(Some(result_timeout))?;
    let mut header = [0u8; 40];
    stream.read_exact(&mut header)?;
    let late = UnixStream::connect(&socket)?;
    assert!(lock.exists());
    drop(late);
    drop(pending);
    let mut ack = [0u8; 1];
    stream.read_exact(&mut ack)?;
    assert_eq!(ack, [1]);
    let mut buffer = Vec::new();
    let frame = read_frame(&mut stream, &mut buffer, DEFAULT_MAX_FRAME_BYTES)?
        .ok_or("missing queued result frame")?;
    assert!(WireReader::new(frame).read_bool()?);
    done_rx
        .recv_timeout(result_timeout)
        .map_err(|_| "coordinator did not exit after idle")??;
    assert!(!socket.exists(), "coordinator socket survived idle exit");
    assert!(!lock.exists(), "coordinator lock survived idle exit");
    Ok(())
}

#[test]
fn client_retries_after_pre_response_eof() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let (socket, lock) = crate::execution::coordinator::test_endpoint_paths(&workspace)?;
    let listener = UnixListener::bind(&socket)?;
    let fake_socket = socket.clone();
    let fake = std::thread::spawn(move || -> std::io::Result<()> {
        loop {
            let (mut stream, _) = listener.accept()?;
            let mut buffer = Vec::new();
            if matches!(
                read_frame(&mut stream, &mut buffer, DEFAULT_MAX_FRAME_BYTES),
                Ok(Some(_))
            ) {
                fs::remove_file(&fake_socket)?;
                return Ok(());
            }
        }
    });
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = crate::execution::coordinator_key(&request)?;
    let mut subscription = client.subscribe_check(key, &request.args)?;
    let outcome = poll_until(&mut subscription, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    drop(subscription);
    drop(client);
    fake.join().map_err(|_| "fake coordinator panicked")??;
    wait_endpoint_gone(&workspace, result_timeout)?;
    let _ = fs::remove_file(&lock);
    Ok(())
}

#[test]
fn probe_connection_does_not_expire_idle_window_before_subscription() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    drop(holder);
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    std::thread::sleep(Duration::from_millis(700));
    assert!(
        coordinator.child_mut()?.try_wait()?.is_none(),
        "coordinator exited before subscription"
    );
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut subscription = client.subscribe_check(key, &request.args)?;
    let outcome = poll_until(&mut subscription, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    drop(subscription);
    drop(client);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)?;
    Ok(())
}

#[test]
fn last_disconnect_reaps_a_blocked_generator_and_releases_the_coordinator() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "orphan",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let timeout = Duration::from_secs(60);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli_binary()?, &workspace, timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut request = isolated_check_request(&workspace);
    request.args.push("-j1".into());
    let subscription =
        client.subscribe_check(isolated_coordinator_key(&request)?, &request.args)?;
    let mut gate = accept_gate(&listener, timeout)?;
    let pid = fs::read_to_string(workspace.join(".crabinary-run/started"))?;
    let child = PathBuf::from(format!("/proc/{}", pid.trim().parse::<u32>()?));
    assert!(child.exists());
    drop(holder);
    drop(subscription);
    gate.set_read_timeout(Some(Duration::from_secs(10)))?;
    assert_eq!(gate.read(&mut [0])?, 0);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, Duration::from_secs(10))?;
    assert!(!child.exists(), "abandoned script was not reaped");
    assert!(!workspace.join(".crabinary-run/finished").exists());
    Ok(())
}

fn compiler_child(
    mut pid: u32,
    coordinator: u32,
) -> std::result::Result<PathBuf, Box<dyn std::error::Error>> {
    loop {
        let path = PathBuf::from(format!("/proc/{pid}"));
        let status = fs::read_to_string(path.join("status"))?;
        let parent = status
            .lines()
            .find_map(|line| line.strip_prefix("PPid:"))
            .ok_or("missing compiler parent")?
            .trim()
            .parse::<u32>()?;
        if parent == coordinator {
            return Ok(path);
        }
        assert!(parent > 1, "macro ran outside the coordinator");
        pid = parent;
    }
}

#[test]
fn last_disconnect_reaps_blocked_macro_expansion_and_allows_the_next_check() -> Test {
    let scratch = Scratch::new()?;
    let macro_source = r#"
extern crate proc_macro;
use proc_macro::TokenStream;
use std::{io::Write, os::{fd::OwnedFd, unix::net::UnixStream}, path::Path, process::{Command, Stdio}};
#[proc_macro]
pub fn blocked(input: TokenStream) -> TokenStream {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut gate = UnixStream::connect(root.join("gate")).unwrap();
    let mut child = Command::new("/bin/cat")
        .stdin(OwnedFd::from(gate.try_clone().unwrap()))
        .stdout(Stdio::null())
        .spawn().unwrap();
    gate.write_all(&std::process::id().to_le_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    input
}
"#;
    let workspace = scratch.workspace(
        "macro",
        &[
            ("Cargo.toml", WORKSPACE_ROOT_MANIFEST),
            ("Cargo.lock", WORKSPACE_LOCK),
            (
                "corelib/Cargo.toml",
                &format!("{WORKSPACE_CORELIB_MANIFEST}\n[lib]\nproc-macro = true\n"),
            ),
            ("corelib/src/lib.rs", macro_source),
            ("app/Cargo.toml", WORKSPACE_APP_MANIFEST),
            (
                "app/src/lib.rs",
                "corelib::blocked! { pub fn answer() -> i32 { 42 } }\n",
            ),
        ],
    )?;
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let timeout = Duration::from_secs(60);
    let teardown = Duration::from_secs(10);
    let mut request = isolated_check_request(&workspace);
    request
        .args
        .extend(["-j1".into(), "-p".into(), "app".into()]);
    let (socket, lock) = endpoint_paths(&workspace)?;
    let start = || -> std::result::Result<_, Box<dyn std::error::Error>> {
        let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, timeout)?;
        let subscription = CoordinatorClient::connect_or_start(&workspace)?
            .subscribe_check(isolated_coordinator_key(&request)?, &request.args)?;
        let mut gate = accept_gate(&listener, timeout)?;
        let mut pid = [0; 4];
        gate.read_exact(&mut pid)?;
        let compiler = compiler_child(u32::from_le_bytes(pid), coordinator.child_mut()?.id())?;
        drop(holder);
        Ok((coordinator, subscription, gate, compiler))
    };
    let (mut coordinator, subscription, mut gate, compiler) = start()?;
    drop(subscription);
    gate.set_read_timeout(Some(teardown))?;
    assert_eq!(
        gate.read(&mut [0])?,
        0,
        "a macro descendant kept the gate open"
    );
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, teardown)?;
    assert!(!compiler.exists(), "compiler not reaped");

    let (mut coordinator, mut subscription, gate, _) = start()?;
    gate.shutdown(std::net::Shutdown::Write)?;
    let outcome = poll_until(&mut subscription, Some(timeout))?;
    assert_eq!(outcome.exit_code, 0);
    assert!(
        outcome
            .explanations
            .iter()
            .any(|record| record.unit_id == subscription.unit_id)
    );
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, teardown)
}

#[test]
fn cancel_unblocks_poll_result_without_waiting_for_timeout() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let (mut coordinator, holder) = spawn_coordinator(&cli, &workspace, result_timeout)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let subscription = client.subscribe_check(key, &request.args)?;
    let mut gate = accept_gate(&listener, result_timeout)?;
    drop(holder);
    let (started_tx, started_rx) = mpsc::channel();
    let mut poller = subscription.clone();
    let poller_thread = std::thread::spawn(move || {
        crate::execution::coordinator::install_wait_hook(move || {
            let _ = started_tx.send(());
        });
        poller.poll_result(result_timeout)
    });
    started_rx.recv_timeout(result_timeout)?;
    let mut short = subscription.clone();
    let (short_tx, short_rx) = mpsc::channel();
    let short_poller = std::thread::spawn(move || {
        let _ = short_tx.send(short.poll_result(Duration::from_millis(10)));
    });
    let short_result = short_rx.recv_timeout(Duration::from_secs(1));
    let cancel_started = Instant::now();
    subscription.cancel()?;
    let cancel_elapsed = cancel_started.elapsed();
    let poll_outcome = poller_thread.join().map_err(|_| "poller thread panicked")?;
    short_poller.join().map_err(|_| "short poller panicked")?;
    assert!(
        short_result??.is_none(),
        "a clone consumed the gated result"
    );
    assert!(
        cancel_elapsed < Duration::from_secs(1),
        "cancel blocked for {cancel_elapsed:?}"
    );
    assert!(
        poll_outcome.is_err(),
        "cancelled poll returned {poll_outcome:?}"
    );
    gate.write_all(b"G")?;
    let mut ack = [0u8; 1];
    gate.read_exact(&mut ack)?;
    assert_eq!(ack, [b'K']);
    drop(client);
    let (socket, lock) = endpoint_paths(&workspace)?;
    wait_coordinator_cleanup(&mut coordinator, &socket, &lock, result_timeout)?;
    Ok(())
}

#[test]
fn poll_result_timeout_preserves_partial_response_frame() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let (socket, _) = endpoint_paths(&workspace)?;
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::temp_dir().join(format!("crabinary-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let server = std::thread::spawn(move || -> std::result::Result<(), String> {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
            let mut buf = Vec::new();
            let frame = read_frame(&mut stream, &mut buf, DEFAULT_MAX_FRAME_BYTES)
                .map_err(|e| e.to_string())?;
            if frame.is_none() {
                continue;
            }
            let mut header = Vec::new();
            let mut writer = WireWriter::new(&mut header);
            writer.write_u64(77);
            SnapshotHash::ZERO.encode(&mut writer);
            stream.write_all(&header).map_err(|e| e.to_string())?;
            let mut payload = Vec::new();
            let mut writer = WireWriter::new(&mut payload);
            writer.write_bool(true);
            writer.write_i32(0);
            writer.write_str("").map_err(|e| e.to_string())?;
            writer.write_str("").map_err(|e| e.to_string())?;
            let mut encoded = Vec::new();
            write_frame(&mut encoded, &payload).map_err(|e| e.to_string())?;
            stream.write_all(&[1]).map_err(|e| e.to_string())?;
            stream.write_all(&encoded[..2]).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(1200));
            stream.write_all(&encoded[2..]).map_err(|e| e.to_string())?;
            return Ok(());
        }
        Err("no subscription connection".into())
    });
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut subscription = client.subscribe_check(key, &request.args)?;
    let first_started = Instant::now();
    let first = subscription.poll_result(Duration::from_millis(100));
    let first_elapsed = first_started.elapsed();
    let server_result = server.join().map_err(|_| "fake server thread panicked")?;
    let _ = fs::remove_file(&socket);
    server_result?;
    assert!(matches!(first, Ok(None)), "first poll returned {first:?}");
    assert!(
        first_elapsed < Duration::from_secs(1),
        "poll waited {first_elapsed:?} ignoring timeout"
    );
    let outcome = poll_until(&mut subscription, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    Ok(())
}

#[test]
fn coordinator_detached_from_editor_worker_process_group_survives_worker_kill() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "w",
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("build.rs", GATE_BUILD_SCRIPT),
        ],
    )?;
    let cli = cli_binary()?;
    let result_timeout = observed_cold_check_timeout(&scratch)?;
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let command = editor_worker_command(&cli, &workspace);
    let mut editor = ChildGuard::spawn(command)?;
    send_external_check(&mut editor, &workspace.join("src/lib.rs"))?;
    let mut gate = accept_gate(&listener, result_timeout)?;
    editor.kill();
    let client = CoordinatorClient::connect_or_start(&workspace)
        .map_err(|e| format!("connect after kill: {e}"))?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let mut terminal = client
        .subscribe_check(key, &request.args)
        .map_err(|e| format!("subscribe: {e}"))?;
    let request_id = terminal.request_id;
    gate.write_all(b"G")
        .map_err(|e| format!("gate write: {e}"))?;
    let mut ack = [0u8; 1];
    gate.read_exact(&mut ack)
        .map_err(|e| format!("gate read: {e}"))?;
    assert_eq!(ack, [b'K']);
    let outcome = poll_until(&mut terminal, Some(result_timeout))?;
    assert_eq!(outcome.exit_code, 0);
    assert!(
        outcome
            .explanations
            .iter()
            .all(|record| record.request_id == request_id)
    );
    let started = fs::read_to_string(workspace.join(".crabinary-run/started"))?;
    let finished = fs::read_to_string(workspace.join(".crabinary-run/finished"))?;
    assert_eq!(started, finished);
    assert_eq!(started.lines().count(), 1);
    drop(terminal);
    drop(client);
    wait_endpoint_gone(&workspace, result_timeout)?;
    Ok(())
}

#[test]
fn isolated_public_client_workspace_fixture_preserves_member_result() -> Test {
    let scratch = Scratch::new()?;
    let workspace = scratch.workspace(
        "ws",
        &[
            ("Cargo.toml", WORKSPACE_ROOT_MANIFEST),
            ("Cargo.lock", WORKSPACE_LOCK),
            ("corelib/Cargo.toml", WORKSPACE_CORELIB_MANIFEST),
            ("corelib/src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
            ("app/Cargo.toml", WORKSPACE_APP_MANIFEST),
            (
                "app/src/main.rs",
                "fn main() { println!(\"workspace={}\", corelib::answer()); }\n",
            ),
        ],
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let timeout = observed_cold_check_timeout(&scratch)?;
    let lock_before = fs::read(workspace.join("Cargo.lock"))?;
    let (status, stdout) = run_cli(
        &scratch,
        &workspace,
        &cli,
        &adapter,
        &[
            "run",
            "--locked",
            "--offline",
            "--target-dir",
            "target",
            "-p",
            "app",
        ],
        timeout,
    )?;
    assert!(status.success());
    assert_eq!(String::from_utf8(stdout)?, "workspace=42\n");
    assert!(workspace.join("target/debug/app").is_file());
    assert_eq!(fs::read(workspace.join("Cargo.lock"))?, lock_before);
    wait_endpoint_gone(&workspace, timeout)?;
    Ok(())
}

const SUBSCRIPTION_WIRE_RESULT_FRAME: u8 = 1;
const SUBSCRIPTION_WIRE_MESSAGE_FRAME: u8 = 2;
const SUBSCRIPTION_WIRE_OUTPUT_FRAME: u8 = 3;

fn subscription_wire_response_frame(
    tag: u8,
    payload: &[u8],
) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut frame = vec![tag];
    write_frame(&mut frame, payload)?;
    Ok(frame)
}

fn subscription_wire_terminal_payload(
    exit_code: i32,
    inline_output: &str,
    messages: Option<&[u8]>,
    tail: &[u8],
) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut payload = Vec::new();
    let mut writer = WireWriter::new(&mut payload);
    writer.write_bool(true);
    writer.write_i32(exit_code);
    writer.write_str(inline_output)?;
    if let Some(messages) = messages {
        writer.write_bytes(messages)?;
    }
    writer.write_raw(tail);
    Ok(payload)
}

fn subscription_wire_explanation_tail() -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>>
{
    let record = WorkExplanationRecord {
        request_id: 999,
        unit_id: UnitId(SnapshotHash::ZERO),
        stage: "semantic".to_owned(),
        first_changed_input: None,
        change_path: Vec::new(),
        decision: ReuseDecision::CacheHit,
        fallback: None,
        cpu_time: Duration::ZERO,
        elapsed_time: Duration::ZERO,
        additional_bytes: 0,
    };
    let mut tail = Vec::new();
    record.encode(&mut WireWriter::new(&mut tail))?;
    Ok(tail)
}

fn run_subscription_wire_server(
    listener: &UnixListener,
    frames: &[Vec<u8>],
) -> std::result::Result<(), String> {
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err("fake coordinator server accept timed out".to_owned());
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        stream
            .set_nonblocking(false)
            .map_err(|error| error.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        let mut buffer = Vec::new();
        let request = read_frame(&mut stream, &mut buffer, DEFAULT_MAX_FRAME_BYTES)
            .map_err(|error| error.to_string())?;
        if request.is_none() {
            continue;
        }
        let mut header = Vec::new();
        let mut writer = WireWriter::new(&mut header);
        writer.write_u64(77);
        SnapshotHash::ZERO.encode(&mut writer);
        stream
            .write_all(&header)
            .map_err(|error| error.to_string())?;
        for frame in frames {
            stream.write_all(frame).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
}

type SubscriptionWireServerReceiver = mpsc::Receiver<std::result::Result<(), String>>;

fn subscription_with_wire_frames(
    scratch: &Scratch,
    name: &str,
    frames: Vec<Vec<u8>>,
) -> std::result::Result<
    (
        CoordinatorSubscription,
        SubscriptionWireServerReceiver,
        PathBuf,
    ),
    Box<dyn std::error::Error>,
> {
    let workspace = scratch.workspace(
        name,
        &[
            ("Cargo.toml", PACKAGE_MANIFEST),
            ("Cargo.lock", PACKAGE_LOCK),
            ("src/lib.rs", "pub fn answer() -> i32 { 42 }\n"),
        ],
    )?;
    let (socket, _) = endpoint_paths(&workspace)?;
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::temp_dir().join(format!("crabinary-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_subscription_wire_server(&listener, &frames));
    });
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let request = isolated_check_request(&workspace);
    let key = isolated_coordinator_key(&request)?;
    let subscription = client.subscribe_check(key, &request.args)?;
    Ok((subscription, receiver, socket))
}

fn finish_subscription_wire_server(
    server: &SubscriptionWireServerReceiver,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    match server.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => Ok(result?),
        Err(_) => Err("fake coordinator server timed out".into()),
    }
}

fn complete_subscription_wire_server(
    server: &SubscriptionWireServerReceiver,
    socket: &Path,
) -> Test {
    let result = finish_subscription_wire_server(server);
    let _ = fs::remove_file(socket);
    result
}

fn subscription_wire_child_name(name: &str) -> String {
    let module = module_path!();
    let module = module.strip_prefix("crabinary::").unwrap_or(module);
    let name = name
        .strip_prefix("crabinary::")
        .unwrap_or(name)
        .strip_prefix("::")
        .unwrap_or(name);
    let qualified = format!("{module}::");
    if name == module || name.starts_with(&qualified) {
        name.to_owned()
    } else {
        format!("{module}::{name}")
    }
}

fn write_subscription_wire_marker() -> Test {
    if let Ok(path) = std::env::var("CRABINARY_SUBSCRIPTION_WIRE_MARKER")
        && !path.is_empty()
    {
        fs::write(path, "ok\n")?;
    }
    Ok(())
}

fn subscription_wire_blocked_probe(
    scratch: &Scratch,
    name: &str,
    frames: Vec<Vec<u8>>,
    allow_ready: bool,
) -> Test {
    let (mut subscription, server, socket) = subscription_with_wire_frames(scratch, name, frames)?;
    let started = Instant::now();
    let result = subscription.poll_result(Duration::from_millis(10));
    let elapsed = started.elapsed();
    let _ = subscription.clone().cancel();
    drop(subscription);
    let _ = server.recv_timeout(Duration::from_secs(3));
    let _ = fs::remove_file(&socket);
    assert!(
        elapsed < Duration::from_secs(2),
        "bounded poll ignored the 10ms deadline: {elapsed:?}"
    );
    match &result {
        Ok(None) => {}
        Ok(Some(outcome)) if allow_ready => {
            assert_eq!(outcome.exit_code, 0);
            assert_eq!(outcome.explanations.len(), 0);
        }
        Ok(Some(outcome)) => {
            panic!("bounded poll returned a terminal outcome without a result frame: {outcome:?}")
        }
        Err(error) => panic!("bounded poll returned {error:?} after {elapsed:?}"),
    }
    write_subscription_wire_marker()
}

fn subscription_wire_wait_terminal_deliver(scratch: &Scratch) -> Test {
    let tail = subscription_wire_explanation_tail()?;
    let payload = subscription_wire_terminal_payload(0, "", Some(b"inline-message\n"), &tail)?;
    let frames = vec![
        subscription_wire_response_frame(
            SUBSCRIPTION_WIRE_OUTPUT_FRAME,
            b"warning: streamed-output\n",
        )?,
        subscription_wire_response_frame(SUBSCRIPTION_WIRE_MESSAGE_FRAME, b"streamed-message\n")?,
        subscription_wire_response_frame(SUBSCRIPTION_WIRE_RESULT_FRAME, &payload)?,
    ];
    let (subscription, server, socket) =
        subscription_with_wire_frames(scratch, "deliver-messages", frames)?;
    let request_id = subscription.request_id;
    let mut frame = Vec::new();
    let wait_result = subscription.wait_terminal(&mut frame);
    let _ = subscription.clone().cancel();
    drop(subscription);
    complete_subscription_wire_server(&server, &socket)?;
    let (outcome, output, messages) = wait_result?;
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(&*output, "warning: streamed-output\n");
    assert_eq!(messages, &b"inline-message\n"[..]);
    assert_eq!(outcome.explanations.len(), 1);
    let record = outcome
        .explanations
        .first()
        .ok_or("valid delivered frame returned no explanation")?;
    assert_eq!(record.stage, "semantic");
    assert_eq!(record.request_id, request_id);
    std::io::stderr().write_all(messages)?;
    write_subscription_wire_marker()
}

#[test]
fn subscription_wire_blocked_stderr_worker() -> Test {
    let Ok(mode) = std::env::var("CRABINARY_SUBSCRIPTION_WIRE_MODE") else {
        return Ok(());
    };
    let scratch = Scratch::new()?;
    match mode.as_str() {
        "streamed" => {
            let chunk = vec![b's'; 64 * 1024];
            let mut frames = Vec::new();
            for _ in 0..32 {
                frames.push(subscription_wire_response_frame(
                    SUBSCRIPTION_WIRE_MESSAGE_FRAME,
                    &chunk,
                )?);
            }
            let payload = subscription_wire_terminal_payload(0, "", Some(b""), &[])?;
            frames.push(subscription_wire_response_frame(
                SUBSCRIPTION_WIRE_RESULT_FRAME,
                &payload,
            )?);
            subscription_wire_blocked_probe(&scratch, "blocked-streamed", frames, true)
        }
        "inline" => {
            let messages = vec![b'i'; 2 * 1024 * 1024];
            let payload = subscription_wire_terminal_payload(0, "", Some(&messages), &[])?;
            let frames = vec![subscription_wire_response_frame(
                SUBSCRIPTION_WIRE_RESULT_FRAME,
                &payload,
            )?];
            subscription_wire_blocked_probe(&scratch, "blocked-inline", frames, true)
        }
        "deliver" => subscription_wire_wait_terminal_deliver(&scratch),
        _ => Err(format!("unknown subscription wire mode {mode}").into()),
    }
}

fn run_subscription_wire_worker(
    scratch: &Scratch,
    mode: &str,
) -> std::result::Result<Vec<u8>, Box<dyn std::error::Error>> {
    let marker = scratch
        .root
        .join(format!("subscription-wire-{mode}.marker"));
    let _ = fs::remove_file(&marker);
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--exact")
        .arg(subscription_wire_child_name(
            "subscription_wire_blocked_stderr_worker",
        ))
        .arg("--nocapture")
        .env("CRABINARY_SUBSCRIPTION_WIRE_MODE", mode)
        .env("CRABINARY_SUBSCRIPTION_WIRE_MARKER", &marker)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    sanitize_compiler_env(&mut command);
    scrub_target_env(&mut command);
    let mut guard = ChildGuard::spawn(command)?;
    let mut worker_stderr = guard
        .child_mut()?
        .stderr
        .take()
        .ok_or("missing worker stderr")?;
    let mut worker_stdout = guard
        .child_mut()?
        .stdout
        .take()
        .ok_or("missing worker stdout")?;
    let status = match guard.wait_timeout(Duration::from_secs(6)) {
        Ok(status) => status,
        Err(error) => {
            guard.kill();
            let mut drained = Vec::new();
            let _ = worker_stderr.read_to_end(&mut drained);
            let mut drained_stdout = Vec::new();
            let _ = worker_stdout.read_to_end(&mut drained_stdout);
            return Err(format!(
                "subscription wire worker {mode} exceeded bounded wait ({error}); reaped after timeout, stderr tail: {}",
                String::from_utf8_lossy(&drained)
            )
            .into());
        }
    };
    let mut stderr = Vec::new();
    worker_stderr.read_to_end(&mut stderr)?;
    let mut stdout = Vec::new();
    worker_stdout.read_to_end(&mut stdout)?;
    if !status.success() {
        return Err(format!(
            "subscription wire worker {mode} exited {status}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
        .into());
    }
    let marker_text = fs::read_to_string(&marker)
        .map_err(|error| format!("subscription wire worker {mode} wrote no marker: {error}"))?;
    assert_eq!(marker_text.trim(), "ok", "worker {mode} marker mismatch");
    Ok(stderr)
}

#[test]
fn poll_result_deadline_bounds_blocked_stderr_streamed_messages() -> Test {
    let scratch = Scratch::new()?;
    let _ = run_subscription_wire_worker(&scratch, "streamed")?;
    Ok(())
}

#[test]
fn poll_result_deadline_bounds_blocked_stderr_inline_messages() -> Test {
    let scratch = Scratch::new()?;
    let _ = run_subscription_wire_worker(&scratch, "inline")?;
    Ok(())
}

#[test]
fn wait_terminal_delivers_inline_and_streamed_messages_to_stderr() -> Test {
    let scratch = Scratch::new()?;
    let stderr = run_subscription_wire_worker(&scratch, "deliver")?;
    let text = String::from_utf8_lossy(&stderr);
    let streamed = text
        .find("streamed-message")
        .ok_or("streamed message missing from worker stderr")?;
    let inline = text
        .find("inline-message")
        .ok_or("inline message missing from worker stderr")?;
    assert!(
        streamed < inline,
        "streamed message must precede inline terminal message on stderr"
    );
    Ok(())
}

#[test]
fn poll_editor_result_rejects_missing_terminal_message_length() -> Test {
    let scratch = Scratch::new()?;
    let payload = subscription_wire_terminal_payload(0, "warning: unused variable\n", None, &[])?;
    let frames = vec![subscription_wire_response_frame(
        SUBSCRIPTION_WIRE_RESULT_FRAME,
        &payload,
    )?];
    let (mut subscription, server, socket) =
        subscription_with_wire_frames(&scratch, "editor-missing-messages", frames)?;
    let result = subscription.poll_editor_result(Duration::from_secs(5));
    complete_subscription_wire_server(&server, &socket)?;
    assert!(
        matches!(
            result,
            Err(crate::error::CrabinaryError::WireTruncated {
                needed: 4,
                remaining: 0
            })
        ),
        "missing terminal message length returned {result:?}"
    );
    Ok(())
}

#[test]
fn poll_editor_result_rejects_bad_explanation_tail() -> Test {
    let scratch = Scratch::new()?;
    let payload = subscription_wire_terminal_payload(
        0,
        "warning: unused variable\n",
        Some(b"message\n"),
        &[0xff],
    )?;
    let frames = vec![subscription_wire_response_frame(
        SUBSCRIPTION_WIRE_RESULT_FRAME,
        &payload,
    )?];
    let (mut subscription, server, socket) =
        subscription_with_wire_frames(&scratch, "editor-bad-tail", frames)?;
    let result = subscription.poll_editor_result(Duration::from_secs(5));
    complete_subscription_wire_server(&server, &socket)?;
    assert!(
        matches!(
            result,
            Err(crate::error::CrabinaryError::WireTruncated {
                needed: 8,
                remaining: 1
            })
        ),
        "bad explanation tail returned {result:?}"
    );
    Ok(())
}

#[test]
fn poll_editor_result_accepts_valid_inline_and_streamed_output() -> Test {
    let scratch = Scratch::new()?;
    let tail = subscription_wire_explanation_tail()?;
    let inline_payload = subscription_wire_terminal_payload(
        0,
        "warning: unused variable\n",
        Some(b"message\n"),
        &tail,
    )?;
    let inline_frames = vec![subscription_wire_response_frame(
        SUBSCRIPTION_WIRE_RESULT_FRAME,
        &inline_payload,
    )?];
    let (mut inline_subscription, server, socket) =
        subscription_with_wire_frames(&scratch, "editor-valid-inline", inline_frames)?;
    let inline_result = inline_subscription.poll_editor_result(Duration::from_secs(5));
    complete_subscription_wire_server(&server, &socket)?;
    let inline_delivered = match inline_result {
        Ok(Some(delivered)) => delivered,
        other => {
            return Err(format!("valid inline editor frame returned {other:?}").into());
        }
    };
    assert_eq!(
        inline_delivered,
        (0, "warning: unused variable\n".to_owned())
    );
    let streamed_payload = subscription_wire_terminal_payload(0, "", Some(b"message\n"), &tail)?;
    let streamed_frames = vec![
        subscription_wire_response_frame(
            SUBSCRIPTION_WIRE_OUTPUT_FRAME,
            b"warning: streamed output\n",
        )?,
        subscription_wire_response_frame(SUBSCRIPTION_WIRE_RESULT_FRAME, &streamed_payload)?,
    ];
    let (mut streamed_subscription, server, socket) =
        subscription_with_wire_frames(&scratch, "editor-valid-streamed", streamed_frames)?;
    let streamed_result = streamed_subscription.poll_editor_result(Duration::from_secs(5));
    complete_subscription_wire_server(&server, &socket)?;
    let streamed_delivered = match streamed_result {
        Ok(Some(delivered)) => delivered,
        other => {
            return Err(format!("valid streamed editor frame returned {other:?}").into());
        }
    };
    assert_eq!(
        streamed_delivered,
        (0, "warning: streamed output\n".to_owned())
    );
    Ok(())
}

#[test]
fn poll_result_duration_max_delivers_ready_valid_frame() -> Test {
    let scratch = Scratch::new()?;
    let tail = subscription_wire_explanation_tail()?;
    let payload = subscription_wire_terminal_payload(0, "", Some(b"inline-message\n"), &tail)?;
    let frames = vec![
        subscription_wire_response_frame(
            SUBSCRIPTION_WIRE_OUTPUT_FRAME,
            b"warning: streamed output\n",
        )?,
        subscription_wire_response_frame(SUBSCRIPTION_WIRE_MESSAGE_FRAME, b"streamed-message\n")?,
        subscription_wire_response_frame(SUBSCRIPTION_WIRE_RESULT_FRAME, &payload)?,
    ];
    let (mut subscription, server, socket) =
        subscription_with_wire_frames(&scratch, "duration-max", frames)?;
    let result = subscription.poll_result(Duration::MAX);
    complete_subscription_wire_server(&server, &socket)?;
    let outcome = match result {
        Ok(Some(outcome)) => outcome,
        other => {
            return Err(format!("Duration::MAX poll returned {other:?}").into());
        }
    };
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.explanations.len(), 1);
    let record = outcome
        .explanations
        .first()
        .ok_or("valid MAX frame returned no explanation")?;
    assert_eq!(record.stage, "semantic");
    assert_eq!(record.request_id, 77);
    Ok(())
}
