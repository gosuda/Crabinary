use super::*;
use crate::adapter::{ConfigId, ReuseDecision, TrustGrant};
use crate::lsp::parse_json;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

type Test = Result<(), Box<dyn std::error::Error>>;

static PRIVATE_TEST_STORE: OnceLock<std::io::Result<PathBuf>> = OnceLock::new();

fn private_test_store() -> std::io::Result<PathBuf> {
    match PRIVATE_TEST_STORE.get_or_init(prepare_private_test_store) {
        Ok(path) => Ok(path.clone()),
        Err(error) => Err(std::io::Error::new(error.kind(), error.to_string())),
    }
}

fn prepare_private_test_store() -> std::io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("EXECUTION_TEST_STORE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let exe = std::env::current_exe()?;
    let path = std::env::temp_dir().join(format!(
        "crabinary-execution-test-store-{}",
        std::process::id()
    ));
    if path.exists() {
        fs::remove_dir_all(&path)?;
    }
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    let mut child = std::process::Command::new(exe);
    for key in CHILD_OUTPUT_ENV {
        child.env_remove(key);
    }
    if std::env::var_os("CRABINARY_BIN").is_none()
        && let Ok(cli) = cli_binary()
    {
        child.env("CRABINARY_BIN", cli);
    }
    if std::env::var_os("CRABINARY_ADAPTER_BIN").is_none()
        && let Ok(adapter) = adapter_binary()
    {
        child.env("CRABINARY_ADAPTER_BIN", adapter);
    }
    let status = child
        .args(std::env::args_os().skip(1))
        .env("CRABINARY_STORE_DIR", &path)
        .env("EXECUTION_TEST_STORE_DIR", &path)
        .status();
    let _ = fs::remove_dir_all(&path);
    std::process::exit(status?.code().unwrap_or(1));
}

struct Project(PathBuf);

impl Project {
    fn new() -> std::io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        private_test_store()?;
        let path = std::env::temp_dir().join(format!(
            "ex{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(path.join("src"))?;
        fs::write(
            path.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )?;
        fs::write(
            path.join("Cargo.lock"),
            "version=4\n[[package]]\nname='probe'\nversion='0.1.0'\n",
        )?;
        Ok(Self(path))
    }

    fn request(&self, command: CliCommand, args: &[&str]) -> CliRequest {
        let mut flags = vec!["--locked".to_owned(), "--target-dir=target".to_owned()];
        flags.extend(args.iter().map(|arg| (*arg).to_owned()));
        CliRequest {
            command,
            workspace_root: self.0.clone(),
            args: flags,
            trust: WorkspaceTrust::Trusted(TrustGrant::full(self.0.clone())),
        }
    }
}

const CHILD_OUTPUT_ENV: [&str; 3] = [
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
];

const CHILD_REMOVED_ENV: [&str; 8] = [
    "RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_ENCODED_RUSTDOCFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
];

fn child_removes(name: &str) -> bool {
    CHILD_OUTPUT_ENV.contains(&name)
        || CHILD_REMOVED_ENV.contains(&name)
        || (name.starts_with("CARGO_TARGET_")
            && (name.ends_with("_RUSTFLAGS") || name.ends_with("_RUSTDOCFLAGS")))
}

fn admitted_config(request: &CliRequest) -> std::result::Result<ConfigId, CrabinaryError> {
    Ok(inputs::Options::parse(request)?.config_id(request, std::env::vars_os()))
}

fn admitted_child_config(
    request: &CliRequest,
    store: &Path,
    policy: &str,
) -> std::result::Result<ConfigId, CrabinaryError> {
    let overrides: [(&str, OsString); 4] = [
        ("CRABINARY_BIN", cli_binary()?.into_os_string()),
        ("CRABINARY_ADAPTER_BIN", adapter_binary()?.into_os_string()),
        ("CRABINARY_STORE_DIR", store.as_os_str().to_owned()),
        ("CRABINARY_STORAGE_POLICY", OsString::from(policy)),
    ];
    let mut vars: std::collections::BTreeMap<_, _> = std::env::vars_os()
        .filter(|(name, _)| !name.to_str().is_some_and(child_removes))
        .collect();
    for (key, value) in overrides {
        vars.insert(OsString::from(key), value);
    }
    let options = inputs::Options::parse_with_env(request, |name| {
        vars.get(std::ffi::OsStr::new(name)).cloned()
    })?;
    Ok(options.config_id(request, vars.into_iter()))
}

fn cli_binary() -> std::result::Result<PathBuf, CrabinaryError> {
    resolve_binary("crabinary", "CRABINARY_BIN", inputs::binary(false))
}

fn adapter_binary() -> std::result::Result<PathBuf, CrabinaryError> {
    resolve_binary(
        "crabinary-rustc-1-100",
        "CRABINARY_ADAPTER_BIN",
        inputs::binary(true),
    )
}

fn resolve_binary(
    name: &'static str,
    env_var: &str,
    found: std::result::Result<PathBuf, CrabinaryError>,
) -> std::result::Result<PathBuf, CrabinaryError> {
    if let Ok(path) = found
        && path.is_file()
    {
        return Ok(path);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(value) = std::env::var_os(env_var).filter(|value| !value.is_empty()) {
        candidates.push(PathBuf::from(value));
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            candidates.push(ancestor.join(name));
            candidates.push(ancestor.join("debug").join(name));
            candidates.push(ancestor.join("release").join(name));
        }
    }
    let mut roots: Vec<PathBuf> = [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
    ]
    .into_iter()
    .filter_map(std::env::var_os)
    .filter(|value| !value.is_empty())
    .map(PathBuf::from)
    .collect();
    if let Some(root) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) {
        roots.push(root.join("target"));
    }
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
    for root in &roots {
        candidates.push(root.join(name));
        for profile in ["debug", "release"] {
            candidates.push(root.join(profile).join(name));
        }
        if let Some(parent) = root.parent() {
            for profile in ["debug", "release"] {
                candidates.push(parent.join(profile).join(name));
            }
        }
    }
    if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        return Ok(path);
    }
    Err(CrabinaryError::BinaryNotFound {
        name,
        searched: "test binary search paths".to_owned(),
    })
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        private_test_store()?;
        Ok(Self::unique())
    }

    fn unique() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "exs-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sanitize_compiler_env(command: &mut std::process::Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(child_removes) {
            command.env_remove(key);
        }
    }
}

fn fixture_command(program: &Path, project: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.current_dir(project);
    sanitize_compiler_env(&mut command);
    command
}

fn run_fixture_cli(
    project: &Path,
    store: &Path,
    args: &[&str],
) -> std::result::Result<std::process::Output, Box<dyn std::error::Error>> {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let output = fixture_command(&cli, project)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", store)
        .args(args)
        .output()?;
    Ok(output)
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn private_edit_relinks_without_recompiling_consumers_and_auto_trait_changes_recheck() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let lib = p.0.join("src/lib.rs");
    let original =
        "pub struct Item(pub std::sync::Arc<i32>); #[inline(never)] pub fn value()->i32 { 13 }";
    fs::write(&lib, original)?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn send<T:Send>() {} fn main(){send::<probe::Item>();std::process::exit(probe::value());}",
    )?;
    let plain = run_fixture_cli(&p.0, &store.0, &["run", "--locked", "--target-dir=target"])?;
    assert_eq!(plain.status.code(), Some(13));
    let exe = p.0.join("target/debug/probe");
    let stamp = fs::metadata(&exe)?.modified()?;
    let repeat = run_fixture_cli(&p.0, &store.0, &["run", "--locked", "--target-dir=target"])?;
    assert_eq!(repeat.status.code(), Some(13));
    assert_eq!(fs::metadata(&exe)?.modified()?, stamp);
    fs::write(&lib, original.replace("13", "17"))?;
    let explain = store.0.join("explain.jsonl");
    let explain_arg = format!("--explain-file={}", explain.display());
    let changed = run_fixture_cli(
        &p.0,
        &store.0,
        &["run", "--locked", "--target-dir=target", &explain_arg],
    )?;
    assert_eq!(changed.status.code(), Some(17));
    let records = fs::read_to_string(&explain)?;
    let early_cutoff = records.lines().any(|line| {
        parse_json(line).is_ok_and(|record| {
            record.get("decision").and_then(|value| value.as_str()) == Some("EarlyCutoffValidated")
        })
    });
    assert!(early_cutoff, "explanations: {records}");
    fs::write(&lib, original.replace("sync::Arc", "rc::Rc"))?;
    let rechecked = run_fixture_cli(&p.0, &store.0, &["run", "--locked", "--target-dir=target"])?;
    assert_eq!(rechecked.status.code(), Some(101));
    fs::write(&lib, original)?;
    let restored = run_fixture_cli(&p.0, &store.0, &["run", "--locked", "--target-dir=target"])?;
    assert_eq!(restored.status.code(), Some(13));
    Ok(())
}

#[test]
fn changed_generator_input_or_missing_generated_file_invalidates_but_noise_does_not() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main(){ std::process::exit(include!(concat!(env!("OUT_DIR"),"/value.rs"))); }"#,
    )?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main(){
        use std::{env,fs,io::Write,path::PathBuf};
        for key in ["HOST","TARGET","OPT_LEVEL","PROFILE","DEBUG","CARGO_PKG_NAME","CARGO_MANIFEST_DIR","RUSTC"] { assert!(env::var(key).is_ok(),"{key}"); }
        let file=PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("value.rs");
        fs::write("location",file.to_str().unwrap()).unwrap();
        fs::copy("value",file).unwrap();
        fs::OpenOptions::new().create(true).append(true).open("runs").unwrap().write_all(b"x").unwrap();
        println!("cargo::rerun-if-changed=value");
        println!("cargo:rerun-if-env-changed=PROBE_CONTROL");
    }"#,
    )?;
    let request = p.request(CliCommand::Run, &[]);
    for (value, expected_runs) in [(21, "x"), (21, "x"), (27, "xx")] {
        fs::write(p.0.join("value"), value.to_string())?;
        fs::write(p.0.join("noise"), expected_runs)?;
        assert_eq!(execute_cli_command(&request)?.exit_code, value);
        assert_eq!(fs::read_to_string(p.0.join("runs"))?, expected_runs);
    }
    fs::remove_file(fs::read_to_string(p.0.join("location"))?)?;
    assert_eq!(execute_cli_command(&request)?.exit_code, 27);
    Ok(())
}

#[test]
fn tests_are_isolated_repeated_and_distinguish_build_only_empty_ignored_and_doc_failure() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"/// ```
/// assert_eq!(probe::answer(), 42);
/// ```
/// ```standalone_crate
/// panic!("last doc failed");
/// ```
pub fn answer()->i32 {42}
#[test] fn writes(){ use std::io::Write; std::fs::OpenOptions::new().create(true).append(true).open("witness").unwrap().write_all(b"x").unwrap(); }
#[test] #[ignore] fn fail(){ panic!(); }"#,
    )?;
    let run = |args: &[&str]| execute_cli_command(&p.request(CliCommand::Test, args));
    assert_eq!(run(&["--lib", "--no-run"])?.exit_code, 0);
    assert!(!p.0.join("witness").exists());
    for count in ["x", "xx"] {
        assert_eq!(run(&["--lib"])?.exit_code, 0);
        assert_eq!(fs::read_to_string(p.0.join("witness"))?, count);
    }
    let empty = run(&["--lib", "--", "missing_filter"])?;
    assert_eq!(empty.exit_code, 0);
    assert!(empty.explanations.iter().any(|e| e.stage.contains("empty")));
    assert_eq!(run(&["--lib", "--", "--ignored"])?.exit_code, 101);
    assert_eq!(run(&["--doc"])?.exit_code, 101);
    Ok(())
}

#[test]
fn cancelling_one_subscriber_never_cancels_the_shared_generator() -> Test {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"pub const CODE:&str=env!("BUILD_WITNESS");"#,
    )?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main(){
        use std::{io::{Read,Write},os::unix::net::UnixStream};
        let mut stream=UnixStream::connect("gate").unwrap();
        stream.write_all(b"S").unwrap();
        stream.read_exact(&mut [0]).unwrap();
        println!("cargo::rerun-if-changed=build.rs");
        println!("cargo::rustc-env=BUILD_WITNESS=verified");
    }"#,
    )?;
    let dir = fs::File::open(&p.0)?;
    let listener = UnixListener::bind(format!("/proc/self/fd/{}/gate", dir.as_raw_fd()))?;
    listener.set_nonblocking(true)?;
    let client = CoordinatorClient::connect_or_start(&p.0)?;
    let request = p.request(CliCommand::Check, &[]);
    let key = inputs::Options::parse(&request)?.key(&request)?;
    let mut stale = key.clone();
    stale.snapshot = SavedDisk(SnapshotHash::ZERO);
    assert!(client.subscribe_check(stale, &request.args).is_err());
    let mut a = client.subscribe_check(key.clone(), &request.args)?;
    let timeout = Duration::from_secs(120);
    let until = std::time::Instant::now() + timeout;
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() >= until =>
            {
                return Err(format!("gate accept timed out after {} s", timeout.as_secs()).into());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(a.poll_result(Duration::from_millis(10))?.is_none());
            }
            Err(e) => return Err(e.into()),
        }
    };
    stream.read_exact(&mut [0])?;
    let mut b = client.subscribe_check(key, &request.args)?;
    assert_ne!(a.request_id, b.request_id);
    a.cancel()?;
    stream.write_all(b"X")?;
    let result = b.poll_result(timeout)?.ok_or("lost remaining subscriber")?;
    assert_eq!(result.exit_code, 0);
    assert!(
        result
            .explanations
            .iter()
            .any(|e| e.decision == ReuseDecision::SharedActiveTask)
    );
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn a_one_slot_runner_can_check_another_workspace_without_freeing_its_slot() -> Test {
    use std::process::Stdio;

    let outer = Project::new()?;
    let nested = Project::new()?;
    let store = Scratch::new()?;
    fs::write(
        outer.0.join("src/main.rs"),
        r#"fn main() {
    use std::io::{Read, Write};
    let gate = || {
        println!("ready");
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_exact(&mut [0]).unwrap();
    };
    gate();
    let status = std::process::Command::new(std::env::var_os("CRABINARY_BIN").unwrap())
        .current_dir(std::env::args_os().nth(1).unwrap())
        .args(["check", "--lib", "--locked", "--target-dir=target", "-j1"])
        .status().unwrap();
    assert!(status.success());
    std::fs::write("finished", "checked").unwrap();
    gate();
}"#,
    )?;
    fs::write(
        nested.0.join("build.rs"),
        r#"fn main() {
    std::fs::write("entered", "nested").unwrap();
    println!("cargo::rustc-env=NESTED=checked");
}"#,
    )?;
    fs::write(
        nested.0.join("src/lib.rs"),
        r#"pub const RESULT: &str = env!("NESTED");"#,
    )?;
    let cli = cli_binary()?;
    let mut runner = fixture_command(Path::new("/usr/bin/timeout"), &outer.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", &store.0)
        .args(["--kill-after=2s", "30s"])
        .arg(&cli)
        .args(["run", "--locked", "--target-dir=target", "-j1", "--"])
        .arg(&nested.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let other = permit::PermitPool::unregistered()?;
    for checked in [false, true] {
        let mut ready = [0; 6];
        runner
            .stdout
            .as_mut()
            .ok_or("missing runner output")?
            .read_exact(&mut ready)?;
        assert_eq!(&ready, b"ready\n");
        assert!(other.try_acquire()?.is_none());
        assert_eq!(nested.0.join("entered").exists(), checked);
        assert_eq!(outer.0.join("finished").exists(), checked);
        runner
            .stdin
            .as_mut()
            .ok_or("missing runner input")?
            .write_all(b"G")?;
    }
    let status = runner.wait()?;
    assert!(status.success(), "cross-workspace run exited with {status}");
    assert_eq!(fs::read(nested.0.join("entered"))?, b"nested");
    assert_eq!(fs::read(outer.0.join("finished"))?, b"checked");
    Ok(())
}

#[test]
fn memory_pressure_never_deadlocks_or_oversubscribes_the_cpu_limit() {
    for jobs in 1..=8 {
        assert_eq!(super::job_limit(jobs, "MemAvailable: 0 kB\n"), 1);
        assert_eq!(
            super::job_limit(jobs, "MemTotal: 99999999 kB\nMemAvailable: 100 kB\n"),
            1
        );
        assert_eq!(super::job_limit(jobs, "MemAvailable: 99999999 kB\n"), jobs);
    }
}

fn assert_permits_released(dir: &Path) -> Test {
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        assert_eq!(name, "ctl", "leaked permit entry");
    }
    Ok(())
}

#[test]
fn cancelled_waiter_leaves_the_queue_before_the_holder_exits() -> Test {
    use permit::PermitPool;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::sync_channel;

    const DEADLINE: Duration = Duration::from_secs(5);

    let dir = Scratch::unique();
    let pool = PermitPool::in_dir(dir.0.clone(), 1, Arc::new(String::new))?;
    let (sample, sampled) = sync_channel(1);
    let waiter = PermitPool::in_dir(
        dir.0.clone(),
        None,
        Arc::new(move || {
            let _ = sample.try_send(());
            String::new()
        }),
    )?;
    let cancelled = AtomicBool::new(false);
    std::thread::scope(|scope| -> Test {
        let holder = pool.acquire()?;
        let (send, done) = sync_channel(1);
        let flag = &cancelled;
        scope.spawn(move || {
            let _ = send.send(waiter.acquire_cancellable(|| flag.load(Ordering::Acquire)));
        });
        sampled.recv_timeout(DEADLINE)?;
        sampled.recv_timeout(DEADLINE)?;
        let waiting = || -> std::io::Result<bool> {
            for entry in fs::read_dir(&dir.0)? {
                if entry?.file_name().as_encoded_bytes().starts_with(b"wait-") {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        assert!(waiting()?);
        cancelled.store(true, Ordering::Release);
        assert!(matches!(
            done.recv_timeout(DEADLINE)?,
            Err(CrabinaryError::Cancelled)
        ));
        assert!(!waiting()?);
        assert!(pool.try_acquire()?.is_none());
        drop(holder);
        Ok(())
    })?;
    drop(pool);
    assert_permits_released(&dir.0)
}

#[test]
fn opportunistic_admission_cannot_pass_a_live_fifo_ticket() -> Test {
    use permit::PermitPool;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::Arc;

    let dir = Scratch::unique();
    let pool = PermitPool::in_dir(dir.0.clone(), 1, Arc::new(String::new))?;
    let ticket = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.0.join("wait-2"))?;
    ticket.lock()?;
    assert!(pool.try_acquire()?.is_none());
    drop(ticket);
    let guard = pool
        .try_acquire()?
        .ok_or("abandoned ticket blocked admission")?;
    assert!(pool.try_acquire()?.is_none());
    drop(guard);
    drop(pool);
    assert_permits_released(&dir.0)
}

#[test]
fn failed_admission_removes_its_wait_ticket_before_returning() -> Test {
    use permit::PermitPool;
    use std::sync::Arc;

    let dir = Scratch::unique();
    let live = PermitPool::in_dir(dir.0.clone(), 1, Arc::new(String::new))?;
    let holder = live.acquire()?;
    let invalid = dir.0.join("reg-99");
    let blocker = invalid.clone();
    let waiter = PermitPool::in_dir(
        dir.0.clone(),
        2,
        Arc::new(move || {
            assert!(fs::create_dir(&blocker).is_ok());
            String::new()
        }),
    )?;
    assert!(matches!(
        waiter.acquire(),
        Err(CrabinaryError::Io { source, .. }) if source.kind() == ErrorKind::IsADirectory
    ));
    fs::remove_dir(invalid)?;
    drop(waiter);
    drop(holder);
    drop(live);
    assert_permits_released(&dir.0)
}

#[test]
fn coordinator_admission_tracks_only_live_subscribers() -> Test {
    use permit::PermitPool;
    use std::sync::Arc;

    let dir = Scratch::unique();
    let memory: permit::MemoryReader = Arc::new(|| "MemAvailable: 2097152 kB".into());
    let first = PermitPool::in_dir(dir.0.clone(), 1, Arc::clone(&memory))?;
    let second = PermitPool::in_dir(dir.0.clone(), 3, Arc::clone(&memory))?;
    let coordinator = PermitPool::in_dir(dir.0.clone(), None, memory)?;
    assert_eq!(coordinator.live_limit()?, 1);
    let running = coordinator.acquire()?;
    drop(first);
    assert_eq!(coordinator.live_limit()?, 3);
    drop(running);
    drop(second);
    assert_permits_released(&dir.0)
}

#[test]
fn saturated_fifo_drains_before_admitting_and_overlaps_on_memory_recovery() -> Test {
    use permit::PermitPool;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU8;
    use std::sync::mpsc::{Receiver, sync_channel};
    use std::time::Instant;

    const NORMAL: &str = "MemAvailable: 1048576 kB";
    const PRESSURE: &str = "MemAvailable: 524287 kB";
    const DEADLINE: Duration = Duration::from_secs(5);

    enum Event {
        Sample(u8),
        Enter(char, permit::PermitGuard),
    }

    fn blocked(events: &Receiver<Event>, phase: &AtomicU8, step: u8) -> Test {
        phase.store(step, Ordering::Release);
        let end = Instant::now() + DEADLINE;
        let mut samples = 0;
        while samples < 2 {
            let Event::Sample(current) = events.recv_timeout(end - Instant::now())? else {
                return Err("work entered while saturated".into());
            };
            samples += usize::from(current == step);
        }
        Ok(())
    }

    fn enter(events: &Receiver<Event>) -> Result<(char, permit::PermitGuard), std::io::Error> {
        let end = Instant::now() + DEADLINE;
        loop {
            let event = events
                .recv_timeout(end - Instant::now())
                .map_err(std::io::Error::other)?;
            if let Event::Enter(marker, guard) = event {
                return Ok((marker, guard));
            }
        }
    }

    let dir = Scratch::unique();
    let terminal = PermitPool::in_dir(dir.0.clone(), 2, Arc::new(|| NORMAL.into()))?;
    let editor = PermitPool::in_dir(dir.0.clone(), 2, Arc::new(|| NORMAL.into()))?;
    let phase = Arc::new(AtomicU8::new(0));
    let observed = Arc::clone(&phase);
    let (send, events) = sync_channel(1);
    let samples = send.clone();
    let memory: permit::MemoryReader = Arc::new(move || {
        let current = observed.load(Ordering::Acquire);
        let _ = samples.try_send(Event::Sample(current));
        match current {
            1..=3 => PRESSURE.into(),
            _ => NORMAL.into(),
        }
    });
    let waiter = PermitPool::in_dir(dir.0.clone(), None, memory)?;
    std::thread::scope(move |scope| -> Test {
        let a = terminal.acquire()?;
        let mut trace = String::from("A");
        let b = editor.acquire()?;
        trace.push('B');
        let child = scope.spawn(move || -> Result<()> {
            for marker in ['C', 'D'] {
                send.send(Event::Enter(marker, waiter.acquire()?))
                    .map_err(|_| CrabinaryError::Cancelled)?;
            }
            Ok(())
        });

        blocked(&events, &phase, 0)?;
        blocked(&events, &phase, 1)?;
        trace.push('a');
        drop(a);
        blocked(&events, &phase, 2)?;
        trace.push('b');
        drop(b);
        let (first, c) = enter(&events)?;
        trace.push(first);
        blocked(&events, &phase, 3)?;
        phase.store(4, Ordering::Release);
        let (second, d) = enter(&events)?;
        trace.push(second);
        drop(c);
        trace.push(first.to_ascii_lowercase());
        drop(d);
        trace.push(second.to_ascii_lowercase());
        child.join().map_err(|_| "permit worker panicked")??;
        assert_eq!(trace, "ABabCDcd");
        Ok(())
    })?;
    assert_permits_released(&dir.0)
}

const EXIT_GATE_BUILD_SCRIPT: &str = r#"fn main() {
    use std::{fs, io::{Read, Write}, os::unix::net::UnixStream, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = root.join(".crabinary-run");
    fs::create_dir_all(&run).unwrap();
    let pid = std::process::id().to_string();
    let append = |name: &str| {
        let mut file = fs::OpenOptions::new().create(true).append(true).open(run.join(name)).unwrap();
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

const DETACHED_GATE_HELPER: &str = r#"import os
import socket
import sys

os.setpgid(0, 0)
run = sys.argv[1]
os.makedirs(run, exist_ok=True)
pid = str(os.getpid())
with open(os.path.join(run, "started"), "a") as started:
    started.write(pid + "\n")
gate = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
gate.settimeout(120)
gate.connect(sys.argv[2])
if gate.recv(1) != b"G":
    sys.exit(3)
with open(os.path.join(run, "finished"), "a") as finished:
    finished.write(pid + "\n")
gate.sendall(b"K")
"#;

const DETACHED_GATE_BUILD_SCRIPT: &str = r#"fn main() {
    use std::{os::unix::process::CommandExt, path::Path, process::Command};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = root.join(".crabinary-run");
    let gate = root.join("gate");
    let error = Command::new(__PYTHON__)
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg(__HELPER__)
        .arg(&run)
        .arg(&gate)
        .exec();
    panic!("failed to exec python3 gate helper: {error}");
}"#;

fn proc_parent_and_group(pid: u32) -> Option<(u32, u32)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit(')').next()?.split_whitespace();
    let _state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    Some((parent, group))
}

fn proc_state(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let state = stat.rsplit(')').next()?.split_whitespace().next()?;
    Some(state.to_owned())
}

fn proc_start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit(')').next()?.split_whitespace();
    fields.next()?;
    fields.next()?;
    fields.next()?;
    fields.nth(16)?.parse().ok()
}

fn proc_ancestors(pid: u32) -> Vec<u32> {
    let mut ancestors = Vec::new();
    let mut current = pid;
    for _ in 0..64 {
        let Some((parent, _)) = proc_parent_and_group(current) else {
            break;
        };
        if parent == 0 || parent == current {
            break;
        }
        ancestors.push(parent);
        current = parent;
    }
    ancestors
}

fn proc_has_ancestor(pid: u32, ancestor: u32) -> bool {
    proc_ancestors(pid).contains(&ancestor)
}

fn pidfd_for(pid: u32) -> Option<std::os::fd::OwnedFd> {
    let raw = i32::try_from(pid).ok()?;
    let pid = rustix::process::Pid::from_raw(raw)?;
    rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()
}

fn python3_executable() -> std::result::Result<PathBuf, Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    let path_var = std::env::var_os("PATH").ok_or("PATH is not set while searching for python3")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("python3");
        if let Ok(metadata) = fs::metadata(&candidate)
            && metadata.is_file()
            && (metadata.permissions().mode() & 0o111) != 0
        {
            return Ok(fs::canonicalize(candidate)?);
        }
    }
    Err("python3 executable not found in PATH".into())
}

struct OwnedProcess {
    pid: u32,
    pidfd: std::os::fd::OwnedFd,
}

fn started_pids(workspace: &Path) -> std::result::Result<Vec<u32>, Box<dyn std::error::Error>> {
    let mut pids = Vec::new();
    for line in fs::read_to_string(workspace.join(".crabinary-run/started"))?.lines() {
        pids.push(line.trim().parse()?);
    }
    Ok(pids)
}

fn exit_endpoint(workspace: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
    let root = fs::canonicalize(workspace)?;
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::temp_dir().join(format!("crabinary-{uid}"));
    let hash = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
    let socket = dir.join(format!("{}.sock", &hash[..16]));
    let lock = socket.with_extension("lock");
    Ok((socket, lock))
}

struct ExitCoordinator {
    child: Option<Child>,
    workspace: PathBuf,
    owned: Vec<OwnedProcess>,
    coordinator_start_time: Option<u64>,
}

impl ExitCoordinator {
    fn child_mut(&mut self) -> std::result::Result<&mut Child, Box<dyn std::error::Error>> {
        self.child.as_mut().ok_or("child already reaped".into())
    }

    fn track_descendant(
        &mut self,
        pid: u32,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let coordinator_pid = self.child_mut()?.id();
        let ancestors = proc_ancestors(pid);
        if !ancestors.contains(&coordinator_pid) {
            return Err(format!(
                "build script pid {pid} has no observed ancestry under coordinator pid {coordinator_pid}: parents {ancestors:?}"
            )
            .into());
        }
        if self.owned.iter().any(|owned| owned.pid == pid) {
            return Ok(());
        }
        let pidfd = pidfd_for(pid).ok_or_else(|| {
            format!(
                "build script pid {pid} under coordinator pid {coordinator_pid} has no retained pidfd"
            )
        })?;
        self.owned.push(OwnedProcess { pid, pidfd });
        Ok(())
    }

    fn wait_timeout(
        &mut self,
        timeout: Duration,
    ) -> std::result::Result<ExitStatus, Box<dyn std::error::Error>> {
        let pid = self.child_mut()?.id();
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(status) = self.child_mut()?.try_wait()? {
                self.child = None;
                return Ok(status);
            }
            if std::time::Instant::now() >= deadline {
                return Err(
                    format!("no observed child exit for pid {pid} within {timeout:?}").into(),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn terminate(
        &mut self,
        timeout: Duration,
    ) -> std::result::Result<ExitStatus, Box<dyn std::error::Error>> {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
        match self.wait_timeout(timeout) {
            Ok(status) => Ok(status),
            Err(error) => Err(format!(
                "no observed coordinator exit after SIGKILL within {timeout:?}: {error}"
            )
            .into()),
        }
    }
}

impl Drop for ExitCoordinator {
    fn drop(&mut self) {
        let tracked_pids: Vec<u32> = self.owned.iter().map(|owned| owned.pid).collect();
        let mut pidfds: Vec<std::os::fd::OwnedFd> =
            self.owned.drain(..).map(|owned| owned.pidfd).collect();
        if let Some(coordinator_pid) = self.child.as_ref().map(std::process::Child::id)
            && let Ok(pids) = started_pids(&self.workspace)
        {
            for pid in pids {
                if pid == coordinator_pid || tracked_pids.contains(&pid) {
                    continue;
                }
                if proc_has_ancestor(pid, coordinator_pid)
                    && let Some(pidfd) = pidfd_for(pid)
                {
                    pidfds.push(pidfd);
                }
            }
        }
        if let Some(child) = &mut self.child {
            let pid = child.id();
            if self
                .coordinator_start_time
                .is_some_and(|start| proc_start_time(pid) == Some(start))
                && proc_parent_and_group(pid).is_some_and(|(_, group)| group == pid)
                && let Some(raw_pid) = i32::try_from(pid)
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process_group(raw_pid, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
        for pidfd in pidfds {
            let _ = rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL);
        }
    }
}

fn spawn_exit_coordinator(
    cli: &Path,
    workspace: &Path,
    timeout: Duration,
) -> std::result::Result<(ExitCoordinator, UnixStream), Box<dyn std::error::Error>> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(cli);
    command
        .arg("--coordinator")
        .arg(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    sanitize_compiler_env(&mut command);
    let child = command.spawn()?;
    let coordinator_pid = child.id();
    let coordinator_start_time = proc_start_time(coordinator_pid);
    let mut guard = ExitCoordinator {
        child: Some(child),
        workspace: workspace.to_path_buf(),
        owned: Vec::new(),
        coordinator_start_time,
    };
    let (socket, _) = exit_endpoint(workspace)?;
    let deadline = std::time::Instant::now() + timeout;
    let holder = loop {
        let error = match UnixStream::connect(&socket) {
            Ok(stream) => break stream,
            Err(error) => error,
        };
        if std::time::Instant::now() >= deadline {
            return Err(format!("no coordinator socket connection from pid {coordinator_pid} within {timeout:?}: {error}").into());
        }
        if let Some(status) = guard.child_mut()?.try_wait()? {
            guard.child = None;
            return Err(format!(
                "coordinator pid {coordinator_pid} exited before bind: {status:?}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut stdout =
        guard.child_mut()?.stdout.take().ok_or_else(|| {
            format!("missing coordinator readiness pipe for pid {coordinator_pid}")
        })?;
    let flags = rustix::fs::fcntl_getfl(&stdout).map_err(|error| {
        format!("readiness pipe flags for pid {coordinator_pid} failed: {error}")
    })?;
    rustix::fs::fcntl_setfl(&stdout, flags | rustix::fs::OFlags::NONBLOCK).map_err(|error| {
        format!("readiness pipe nonblocking mode for pid {coordinator_pid} failed: {error}")
    })?;
    let readiness_deadline = std::time::Instant::now() + timeout;
    let byte = loop {
        let mut byte = [0u8; 1];
        match stdout.read(&mut byte) {
            Ok(1) => break byte[0],
            Ok(_) => {
                return Err(format!(
                    "coordinator pid {coordinator_pid} readiness pipe EOF before readiness byte"
                )
                .into());
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                if std::time::Instant::now() >= readiness_deadline {
                    return Err(format!(
                        "no coordinator readiness byte from pid {coordinator_pid} within {timeout:?}"
                    )
                    .into());
                }
                if let Some(status) = guard.child_mut()?.try_wait()? {
                    guard.child = None;
                    return Err(format!(
                        "coordinator pid {coordinator_pid} exited before readiness byte: {status:?}"
                    )
                    .into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                return Err(format!(
                    "coordinator readiness read from pid {coordinator_pid} failed: {error}"
                )
                .into());
            }
        }
    };
    if byte != b'\n' {
        return Err(format!(
            "unexpected coordinator readiness byte {byte:?} from pid {coordinator_pid}"
        )
        .into());
    }
    Ok((guard, holder))
}

fn accept_exit_gate(
    listener: &UnixListener,
    subscription: &mut CoordinatorSubscription,
    timeout: Duration,
) -> std::result::Result<UnixStream, Box<dyn std::error::Error>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => return Ok(stream),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "no gate connection from the build script within {timeout:?}"
                    )
                    .into());
                }
                assert!(
                    subscription
                        .poll_result(Duration::from_millis(10))?
                        .is_none(),
                    "check finished before the gate build script started"
                );
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn assert_gate_eof(
    gate: &mut UnixStream,
    timeout: Duration,
    killed_pid: u32,
    build_pid: u32,
) -> Test {
    let deadline = std::time::Instant::now() + timeout;
    let build_start_time = proc_start_time(build_pid);
    let remaining = deadline
        .checked_duration_since(std::time::Instant::now())
        .unwrap_or(Duration::ZERO);
    if remaining.is_zero() {
        let error = std::io::Error::from(std::io::ErrorKind::TimedOut);
        return Err(format!(
            "no gate EOF within {timeout:?} after SIGKILL of pid {killed_pid}: blocked generator pid {build_pid} survived and still holds the gate open: {error}"
        )
        .into());
    }
    gate.set_read_timeout(Some(remaining)).map_err(|error| {
        format!("could not arm gate read timeout of {remaining:?} for build script pid {build_pid}: {error}")
    })?;
    let mut byte = [0u8; 1];
    match gate.read(&mut byte) {
        Ok(0) => {}
        Ok(read) => {
            return Err(format!(
                "unexpected {read} gate byte(s) after SIGKILL of pid {killed_pid}; expected gate EOF for blocked generator pid {build_pid}"
            )
            .into());
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            return Err(format!(
                "no gate EOF within {timeout:?} after SIGKILL of pid {killed_pid}: blocked generator pid {build_pid} survived and still holds the gate open: {error}"
            )
            .into());
        }
        Err(error) => {
            return Err(format!(
                "gate read after SIGKILL of pid {killed_pid} for blocked generator pid {build_pid} failed: {error}"
            )
            .into());
        }
    }
    loop {
        let observed_state = proc_state(build_pid);
        let terminal = match observed_state.as_deref() {
            None => true,
            Some("Z") => {
                build_start_time.is_none() || build_start_time == proc_start_time(build_pid)
            }
            _ => false,
        };
        if terminal {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "blocked generator pid {build_pid} was still alive with state {observed_state:?} within {timeout:?} after SIGKILL of pid {killed_pid}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_exit_coordinator(guard: &mut ExitCoordinator, workspace: &Path, timeout: Duration) -> Test {
    let status = guard.wait_timeout(timeout)?;
    assert!(
        status.success(),
        "replacement coordinator exited with {status:?}"
    );
    let (socket, lock) = exit_endpoint(workspace)?;
    assert!(!socket.exists(), "coordinator socket survived shutdown");
    assert!(!lock.exists(), "coordinator lock survived shutdown");
    Ok(())
}

#[test]
fn terminated_coordinator_does_not_leave_blocked_generator_for_the_next_one_slot_request() -> Test {
    let _shared_queue = scheduler_cases::shared_queue_guard();
    let project = Project::new()?;
    let workspace = fs::canonicalize(&project.0)?;
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )?;
    fs::write(workspace.join("build.rs"), EXIT_GATE_BUILD_SCRIPT)?;
    let mut request = project.request(CliCommand::Check, &["-j1"]);
    request.workspace_root = workspace.clone();
    request.trust = WorkspaceTrust::Trusted(TrustGrant::full(workspace.clone()));
    let key = inputs::Options::parse(&request)?.key(&request)?;
    let timeout = Duration::from_secs(60);
    let teardown = Duration::from_secs(10);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let (mut first, first_holder) = spawn_exit_coordinator(&cli, &workspace, timeout)?;
    let coordinator_pid = first.child_mut()?.id();
    let mut first_subscription = CoordinatorClient::connect_or_start(&workspace)?
        .subscribe_check(key.clone(), &request.args)?;
    let mut first_gate = accept_exit_gate(&listener, &mut first_subscription, timeout)?;
    let first_build = started_pids(&workspace)?
        .first()
        .copied()
        .ok_or("build script did not record its pid")?;
    assert!(Path::new(&format!("/proc/{first_build}")).exists());
    first.track_descendant(first_build)?;
    first.terminate(teardown)?;
    drop(first_subscription);
    drop(first_holder);
    assert_gate_eof(&mut first_gate, teardown, coordinator_pid, first_build)?;
    let (mut second, second_holder) = spawn_exit_coordinator(&cli, &workspace, timeout)?;
    let mut second_subscription =
        CoordinatorClient::connect_or_start(&workspace)?.subscribe_check(key, &request.args)?;
    let mut second_gate = accept_exit_gate(&listener, &mut second_subscription, timeout)?;
    let second_build = started_pids(&workspace)?
        .get(1)
        .copied()
        .ok_or("replacement build script did not record its pid")?;
    assert_ne!(second_build, first_build);
    second.track_descendant(second_build)?;
    assert!(
        matches!(proc_state(first_build).as_deref(), None | Some("Z")),
        "blocked generator survived the terminated coordinator into the next one-slot request"
    );
    second_gate.write_all(b"G")?;
    let outcome = second_subscription.poll_result(timeout)?.ok_or(format!(
        "no replacement check outcome within {timeout:?} after gate release"
    ))?;
    assert_eq!(outcome.exit_code, 0);
    assert!(workspace.join(".crabinary-run/finished").exists());
    drop(second_subscription);
    drop(second_holder);
    wait_exit_coordinator(&mut second, &workspace, teardown)
}

#[test]
fn killing_coordinator_cancels_generator_in_borrowed_nested_workspace() -> Test {
    let _shared_queue = scheduler_cases::shared_queue_guard();
    let outer = Project::new()?;
    let nested = Project::new()?;
    let store = Scratch::new()?;
    let workspace = fs::canonicalize(&outer.0)?;
    let nested_workspace = fs::canonicalize(&nested.0)?;
    let cli = fs::canonicalize(cli_binary()?)?;
    let adapter = fs::canonicalize(adapter_binary()?)?;
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )?;
    fs::write(
        nested_workspace.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )?;
    fs::write(nested_workspace.join("build.rs"), EXIT_GATE_BUILD_SCRIPT)?;
    let outer_script = r#"fn main() {
    use std::{fs, io::Write, path::Path, process::Command};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = root.join(".crabinary-run");
    fs::create_dir_all(&run).unwrap();
    let mut started = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(run.join("started"))
        .unwrap();
    started
        .write_all(format!("{}\n", std::process::id()).as_bytes())
        .unwrap();
    let status = Command::new(__CLI__)
        .current_dir(__NESTED__)
        .env("CRABINARY_BIN", __CLI__)
        .env("CRABINARY_ADAPTER_BIN", __ADAPTER__)
        .env("CRABINARY_STORE_DIR", __STORE__)
        .args(["check", "--lib", "--locked", "--target-dir=target", "-j1"])
        .status()
        .unwrap();
    let _ = status;
    println!("cargo::rerun-if-changed=build.rs");
}
"#
    .replace("__CLI__", &format!("{cli:?}"))
    .replace("__NESTED__", &format!("{nested_workspace:?}"))
    .replace("__ADAPTER__", &format!("{adapter:?}"))
    .replace("__STORE__", &format!("{:?}", store.0));
    fs::write(workspace.join("build.rs"), outer_script)?;
    let mut request = outer.request(CliCommand::Check, &["-j1"]);
    request.workspace_root = workspace.clone();
    request.trust = WorkspaceTrust::Trusted(TrustGrant::full(workspace.clone()));
    let key = inputs::Options::parse(&request)?.key(&request)?;
    let timeout = Duration::from_secs(60);
    let teardown = Duration::from_secs(10);
    let listener = UnixListener::bind(nested_workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let (mut first, first_holder) = spawn_exit_coordinator(&cli, &workspace, timeout)?;
    let coordinator_pid = first.child_mut()?.id();
    let mut first_subscription =
        CoordinatorClient::connect_or_start(&workspace)?.subscribe_check(key, &request.args)?;
    let mut nested_gate = accept_exit_gate(&listener, &mut first_subscription, timeout)?;
    let (nested_socket, _) = exit_endpoint(&nested_workspace)?;
    let nested_build = started_pids(&nested_workspace)?
        .first()
        .copied()
        .ok_or("nested build script did not record its pid")?;
    first.track_descendant(nested_build)?;
    let outer_build = started_pids(&workspace)?
        .first()
        .copied()
        .ok_or("outer build script did not record its pid")?;
    first.track_descendant(outer_build)?;
    assert!(Path::new(&format!("/proc/{nested_build}")).exists());
    assert!(
        !nested_socket.exists(),
        "nested check started its own coordinator instead of borrowing the outer slot"
    );
    first.terminate(teardown)?;
    drop(first_subscription);
    drop(first_holder);
    assert_gate_eof(&mut nested_gate, teardown, coordinator_pid, nested_build)?;
    assert!(
        matches!(proc_state(nested_build).as_deref(), None | Some("Z")),
        "nested generator survived the terminated coordinator"
    );
    assert!(
        !nested_workspace.join(".crabinary-run/finished").exists(),
        "nested generator wrote completion after the terminated coordinator"
    );
    drop(nested_gate);
    let (socket, lock) = exit_endpoint(&workspace)?;
    let _ = fs::remove_file(socket);
    let _ = fs::remove_file(lock);
    Ok(())
}

#[test]
fn killing_build_script_supervisor_removes_owned_generator_before_failure_returns() -> Test {
    let _shared_queue = scheduler_cases::shared_queue_guard();
    let project = Project::new()?;
    let workspace = fs::canonicalize(&project.0)?;
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )?;
    fs::write(workspace.join("build.rs"), EXIT_GATE_BUILD_SCRIPT)?;
    let mut request = project.request(CliCommand::Check, &["-j1"]);
    request.workspace_root = workspace.clone();
    request.trust = WorkspaceTrust::Trusted(TrustGrant::full(workspace.clone()));
    let key = inputs::Options::parse(&request)?.key(&request)?;
    let timeout = Duration::from_secs(60);
    let teardown = Duration::from_secs(10);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let (mut coordinator, holder) = spawn_exit_coordinator(&cli, &workspace, timeout)?;
    let coordinator_pid = coordinator.child_mut()?.id();
    let mut subscription =
        CoordinatorClient::connect_or_start(&workspace)?.subscribe_check(key, &request.args)?;
    let mut gate = accept_exit_gate(&listener, &mut subscription, timeout)?;
    let build_pid = started_pids(&workspace)?
        .first()
        .copied()
        .ok_or("build script did not record its pid")?;
    assert!(Path::new(&format!("/proc/{build_pid}")).exists());
    coordinator.track_descendant(build_pid)?;
    let (supervisor_pid, generator_group) = proc_parent_and_group(build_pid)
        .ok_or_else(|| format!("generator pid {build_pid} parent and group were not observable"))?;
    let (supervisor_parent, supervisor_group) =
        proc_parent_and_group(supervisor_pid).ok_or_else(|| {
            format!("supervisor pid {supervisor_pid} parent and group were not observable")
        })?;
    let supervisor_cmdline = fs::read(format!("/proc/{supervisor_pid}/cmdline"))?;
    let supervisor_args = String::from_utf8_lossy(&supervisor_cmdline);
    if supervisor_parent != coordinator_pid
        || supervisor_group != supervisor_pid
        || generator_group != supervisor_pid
        || !supervisor_args
            .split('\0')
            .any(|arg| arg == "--build-script-supervisor")
    {
        return Err(format!(
            "generator pid {build_pid} parent pid {supervisor_pid} is not the verified private supervisor under coordinator pid {coordinator_pid}"
        )
        .into());
    }
    let supervisor_pidfd = pidfd_for(supervisor_pid).ok_or_else(|| {
        format!(
            "private supervisor pid {supervisor_pid} for generator pid {build_pid} has no retained pidfd"
        )
    })?;
    rustix::process::pidfd_send_signal(&supervisor_pidfd, rustix::process::Signal::KILL).map_err(
        |error| {
            format!(
                "SIGKILL of private supervisor pid {supervisor_pid} for generator pid {build_pid} failed: {error}"
            )
        },
    )?;
    match subscription.poll_result(timeout) {
        Ok(Some(outcome)) => assert_ne!(
            outcome.exit_code, 0,
            "killed private supervisor did not fail the gated check"
        ),
        Ok(None) => {
            return Err(format!(
                "no failure outcome within {timeout:?} after SIGKILL of private supervisor pid {supervisor_pid}"
            )
            .into());
        }
        Err(_) => {}
    }
    let state_at_failure = proc_state(build_pid);
    assert!(
        matches!(state_at_failure.as_deref(), None | Some("Z")),
        "owned generator pid {build_pid} was still {state_at_failure:?} when the failure returned after its private supervisor was killed"
    );
    assert_gate_eof(&mut gate, teardown, supervisor_pid, build_pid)?;
    assert!(
        !workspace.join(".crabinary-run/finished").exists(),
        "owned generator wrote completion after its private supervisor was killed"
    );
    drop(subscription);
    drop(holder);
    drop(gate);
    wait_exit_coordinator(&mut coordinator, &workspace, teardown)
}

#[test]
fn killing_coordinator_stops_detached_generator_in_its_own_process_group() -> Test {
    let _shared_queue = scheduler_cases::shared_queue_guard();
    let project = Project::new()?;
    let workspace = fs::canonicalize(&project.0)?;
    fs::write(
        workspace.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )?;
    let python3 = python3_executable()?;
    let build_script = DETACHED_GATE_BUILD_SCRIPT
        .replace("__PYTHON__", &format!("{python3:?}"))
        .replace("__HELPER__", &format!("{DETACHED_GATE_HELPER:?}"));
    fs::write(workspace.join("build.rs"), build_script)?;
    let mut request = project.request(CliCommand::Check, &["-j1"]);
    request.workspace_root = workspace.clone();
    request.trust = WorkspaceTrust::Trusted(TrustGrant::full(workspace.clone()));
    let key = inputs::Options::parse(&request)?.key(&request)?;
    let timeout = Duration::from_secs(60);
    let teardown = Duration::from_secs(10);
    let listener = UnixListener::bind(workspace.join("gate"))?;
    listener.set_nonblocking(true)?;
    let cli = cli_binary()?;
    let (mut coordinator, holder) = spawn_exit_coordinator(&cli, &workspace, timeout)?;
    let coordinator_pid = coordinator.child_mut()?.id();
    let (_, coordinator_group) = proc_parent_and_group(coordinator_pid).ok_or_else(|| {
        format!("coordinator pid {coordinator_pid} parent and group were not observable")
    })?;
    let mut subscription =
        CoordinatorClient::connect_or_start(&workspace)?.subscribe_check(key, &request.args)?;
    let mut gate = accept_exit_gate(&listener, &mut subscription, timeout)?;
    let helper_pid = started_pids(&workspace)?
        .first()
        .copied()
        .ok_or("detached helper did not record its pid")?;
    assert!(Path::new(&format!("/proc/{helper_pid}")).exists());
    coordinator.track_descendant(helper_pid)?;
    let (supervisor_pid, helper_group) = proc_parent_and_group(helper_pid)
        .ok_or_else(|| format!("helper pid {helper_pid} parent and group were not observable"))?;
    let (supervisor_parent, supervisor_group) =
        proc_parent_and_group(supervisor_pid).ok_or_else(|| {
            format!("supervisor pid {supervisor_pid} parent and group were not observable")
        })?;
    let supervisor_cmdline = fs::read(format!("/proc/{supervisor_pid}/cmdline"))?;
    let supervisor_args = String::from_utf8_lossy(&supervisor_cmdline);
    if helper_group != helper_pid
        || supervisor_parent != coordinator_pid
        || coordinator_group != coordinator_pid
        || !supervisor_args
            .split('\0')
            .any(|arg| arg == "--build-script-supervisor")
    {
        return Err(format!(
            "detached helper pid {helper_pid} group {helper_group} direct parent supervisor pid {supervisor_pid} group {supervisor_group} parent {supervisor_parent} is not under coordinator pid {coordinator_pid} group {coordinator_group} with a verified --build-script-supervisor supervisor"
        )
        .into());
    }
    coordinator.terminate(teardown)?;
    drop(subscription);
    drop(holder);
    assert_gate_eof(&mut gate, teardown, coordinator_pid, helper_pid)?;
    assert!(
        matches!(proc_state(helper_pid).as_deref(), None | Some("Z")),
        "detached generator survived the terminated coordinator in its own process group"
    );
    assert!(
        !workspace.join(".crabinary-run/finished").exists(),
        "detached generator wrote completion after the terminated coordinator"
    );
    drop(gate);
    let (socket, lock) = exit_endpoint(&workspace)?;
    let _ = fs::remove_file(socket);
    let _ = fs::remove_file(lock);
    Ok(())
}

mod coordinator_cases;
mod inputs_cases;
mod policy_cases;
mod runner_cases;
mod scheduler_cases;
mod store_cases;
