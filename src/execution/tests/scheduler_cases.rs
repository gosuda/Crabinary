use super::super::policy::{DEMAND_WINDOW_REQUESTS, DemandEvent, DemandObservation, size_class};
use super::super::projection::{
    ProjectionKey, QUERY_KIND, SymbolOwnership, SymbolProjection, object_identities,
};
use super::super::stored::TOOL;
use super::*;
use crate::adapter::{ArtifactKind, SnapshotHash, TrustGrant, WorkspaceTrust};
use crate::cache::{CachePolicyKind, GenerationManifest, GenerationStore, PolicySampleLedger};
use crate::execution::permit::{MemoryReader, PermitPool, default_dir};
use crate::lsp::{Json, parse_json};
use rustix::fs::FlockOperation;
use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const NORMAL_MEM: &str = "MemAvailable: 99999999 kB\n";
const PRESSURE_MEM: &str = "MemAvailable: 1024 kB\n";

struct PermitDir {
    base: PathBuf,
    permits: PathBuf,
}

impl PermitDir {
    fn new() -> std::io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "crabinary-sched-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base)?;
        let permits = base.join("permits");
        Ok(Self { base, permits })
    }
}

impl Drop for PermitDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

struct Waiter {
    entered: Receiver<()>,
    release: Sender<()>,
    handle: JoinHandle<std::result::Result<(), String>>,
}

impl Waiter {
    fn wait_entered(&self) -> TestResult {
        self.entered
            .recv_timeout(Duration::from_secs(5))
            .map_err(|err| std::io::Error::other(err).into())
    }

    fn assert_not_entered(&self) -> TestResult {
        match self.entered.try_recv() {
            Err(TryRecvError::Empty) => Ok(()),
            _ => Err(std::io::Error::other("waiter entered unexpectedly").into()),
        }
    }

    fn release_and_join(self) -> TestResult {
        let _ = self.release.send(());
        let outcome = self
            .handle
            .join()
            .map_err(|_| std::io::Error::other("waiter thread panicked"))?;
        outcome.map_err(|detail| std::io::Error::other(detail).into())
    }
}

fn memory_state(text: &str) -> Arc<Mutex<String>> {
    Arc::new(Mutex::new(text.to_owned()))
}

fn set_memory(memory: &Arc<Mutex<String>>, text: &str) {
    *memory.lock().unwrap() = text.to_owned();
}

fn reader(memory: &Arc<Mutex<String>>) -> MemoryReader {
    let state = Arc::clone(memory);
    Arc::new(move || state.lock().unwrap().clone())
}

fn make_pool(dir: &Path, configured: usize, memory: &Arc<Mutex<String>>) -> TestResult<PermitPool> {
    Ok(PermitPool::in_dir(
        dir.to_owned(),
        configured,
        reader(memory),
    )?)
}

fn start_waiter(
    dir: PathBuf,
    configured: usize,
    memory: Arc<Mutex<String>>,
    name: &'static str,
    events: Arc<Mutex<Vec<String>>>,
) -> Waiter {
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let pool =
            PermitPool::in_dir(dir, configured, reader(&memory)).map_err(|err| err.to_string())?;
        let guard = pool.acquire().map_err(|err| err.to_string())?;
        events.lock().unwrap().push(format!("{name}+"));
        entered_tx.send(()).map_err(|err| err.to_string())?;
        release_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|err| err.to_string())?;
        drop(guard);
        drop(pool);
        events.lock().unwrap().push(format!("{name}-"));
        Ok(())
    });
    Waiter {
        entered,
        release,
        handle,
    }
}

fn ticket_seqs(dir: &Path, prefix: &str) -> std::io::Result<Vec<u64>> {
    let mut seqs = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(prefix).and_then(|s| s.strip_prefix('-')) else {
            continue;
        };
        if let Ok(seq) = rest.parse::<u64>() {
            seqs.push(seq);
        }
    }
    seqs.sort_unstable();
    Ok(seqs)
}

fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    condition()
}

fn ticket_locked(path: &Path) -> TestResult<bool> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(false),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(true),
        Err(err) => Err(std::io::Error::from(err).into()),
    }
}

fn hold_count(dir: &Path) -> usize {
    ticket_seqs(dir, "hold").map_or(0, |seqs| seqs.len())
}

fn event_order(events: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    events.lock().unwrap().clone()
}

#[test]
fn permit_directory_is_owner_only_and_under_tmp() -> TestResult {
    let expected = PathBuf::from("/tmp").join(format!(
        "crabinary-permits-{}",
        rustix::process::geteuid().as_raw()
    ));
    assert_eq!(default_dir(), expected);
    let temp = PermitDir::new()?;
    let memory = memory_state(NORMAL_MEM);
    let pool = make_pool(&temp.permits, 2, &memory)?;
    let meta = fs::symlink_metadata(&temp.permits)?;
    assert!(meta.is_dir());
    assert_eq!(meta.mode() & 0o7777, 0o700);
    assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
    let insecure = temp.base.join("insecure");
    fs::create_dir(&insecure)?;
    fs::set_permissions(&insecure, fs::Permissions::from_mode(0o755))?;
    let refused = PermitPool::in_dir(insecure, 2, reader(&memory));
    assert!(refused.is_err());
    drop(pool);
    Ok(())
}

#[test]
fn fifo_admits_oldest_waiter_and_prunes_abandoned_tickets() -> TestResult {
    let temp = PermitDir::new()?;
    let dir = temp.permits.clone();
    DirBuilder::new().mode(0o700).create(&dir)?;
    for name in ["wait-0", "hold-0"] {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(name))?;
    }
    let memory = memory_state(NORMAL_MEM);
    let holder_pool = make_pool(&dir, 1, &memory)?;
    let holder = holder_pool.acquire()?;
    assert!(!dir.join("wait-0").exists());
    assert!(!dir.join("hold-0").exists());
    let held = ticket_seqs(&dir, "hold")?;
    assert_eq!(held.len(), 1);
    assert!(ticket_locked(&dir.join(format!("hold-{}", held[0])))?);
    let events = Arc::new(Mutex::new(Vec::new()));
    let older = start_waiter(
        dir.clone(),
        1,
        Arc::clone(&memory),
        "B",
        Arc::clone(&events),
    );
    assert!(wait_until(
        || ticket_seqs(&dir, "wait").is_ok_and(|v| v.len() == 1)
    ));
    let waiting = ticket_seqs(&dir, "wait")?;
    assert!(ticket_locked(&dir.join(format!("wait-{}", waiting[0])))?);
    let newer = start_waiter(
        dir.clone(),
        1,
        Arc::clone(&memory),
        "C",
        Arc::clone(&events),
    );
    assert!(wait_until(
        || ticket_seqs(&dir, "wait").is_ok_and(|v| v.len() == 2)
    ));
    let queued = ticket_seqs(&dir, "wait")?;
    assert!(queued[0] < queued[1]);
    older.assert_not_entered()?;
    newer.assert_not_entered()?;
    drop(holder);
    older.wait_entered()?;
    newer.assert_not_entered()?;
    older.release_and_join()?;
    newer.wait_entered()?;
    newer.release_and_join()?;
    drop(holder_pool);
    let names = event_order(&events);
    let b = names.iter().position(|name| name == "B+");
    let c = names.iter().position(|name| name == "C+");
    assert!(b < c);
    assert!(names.iter().any(|name| name == "B-"));
    assert!(names.iter().any(|name| name == "C-"));
    Ok(())
}

#[test]
fn live_limit_drop_blocks_entry_until_drain_and_restored_limit_overlaps() -> TestResult {
    let temp = PermitDir::new()?;
    let dir = temp.permits.clone();
    let memory = memory_state(NORMAL_MEM);
    let events = Arc::new(Mutex::new(Vec::new()));
    let pool_a = make_pool(&dir, 2, &memory)?;
    let holder_a = pool_a.acquire()?;
    let pool_b = make_pool(&dir, 2, &memory)?;
    let holder_b = pool_b.acquire()?;
    assert_eq!(hold_count(&dir), 2);
    let one_slot = start_waiter(
        dir.clone(),
        1,
        Arc::clone(&memory),
        "C",
        Arc::clone(&events),
    );
    assert!(wait_until(
        || ticket_seqs(&dir, "wait").is_ok_and(|v| v.len() == 1)
    ));
    assert_eq!(pool_a.live_limit()?, 1);
    let contender = start_waiter(
        dir.clone(),
        2,
        Arc::clone(&memory),
        "D",
        Arc::clone(&events),
    );
    assert!(wait_until(
        || ticket_seqs(&dir, "wait").is_ok_and(|v| v.len() == 2)
    ));
    let queued = ticket_seqs(&dir, "wait")?;
    assert!(queued[0] < queued[1]);
    one_slot.assert_not_entered()?;
    contender.assert_not_entered()?;
    drop(holder_a);
    drop(pool_a);
    thread::sleep(Duration::from_millis(100));
    one_slot.assert_not_entered()?;
    contender.assert_not_entered()?;
    assert_eq!(hold_count(&dir), 1);
    drop(holder_b);
    drop(pool_b);
    one_slot.wait_entered()?;
    contender.assert_not_entered()?;
    thread::sleep(Duration::from_millis(100));
    contender.assert_not_entered()?;
    assert_eq!(hold_count(&dir), 1);
    one_slot.release_and_join()?;
    contender.wait_entered()?;
    let overlap = start_waiter(
        dir.clone(),
        2,
        Arc::clone(&memory),
        "E",
        Arc::clone(&events),
    );
    overlap.wait_entered()?;
    assert_eq!(hold_count(&dir), 2);
    contender.release_and_join()?;
    overlap.release_and_join()?;
    let names = event_order(&events);
    let c = names.iter().position(|name| name == "C+");
    let d = names.iter().position(|name| name == "D+");
    let e = names.iter().position(|name| name == "E+");
    assert!(c < d && d < e);
    Ok(())
}

#[test]
fn memory_pressure_reduces_capacity_and_restoration_allows_overlap() -> TestResult {
    let temp = PermitDir::new()?;
    let dir = temp.permits.clone();
    let memory = memory_state(NORMAL_MEM);
    let events = Arc::new(Mutex::new(Vec::new()));
    let pool_a = make_pool(&dir, 2, &memory)?;
    let holder_a = pool_a.acquire()?;
    let pool_b = make_pool(&dir, 2, &memory)?;
    let holder_b = pool_b.acquire()?;
    assert_eq!(pool_a.live_limit()?, 2);
    set_memory(&memory, PRESSURE_MEM);
    assert_eq!(pool_a.live_limit()?, 1);
    let waiter = start_waiter(
        dir.clone(),
        2,
        Arc::clone(&memory),
        "C",
        Arc::clone(&events),
    );
    assert!(wait_until(
        || ticket_seqs(&dir, "wait").is_ok_and(|v| v.len() == 1)
    ));
    waiter.assert_not_entered()?;
    drop(holder_a);
    thread::sleep(Duration::from_millis(100));
    waiter.assert_not_entered()?;
    assert_eq!(hold_count(&dir), 1);
    drop(holder_b);
    waiter.wait_entered()?;
    assert_eq!(hold_count(&dir), 1);
    set_memory(&memory, NORMAL_MEM);
    assert_eq!(pool_a.live_limit()?, 2);
    let second = start_waiter(
        dir.clone(),
        2,
        Arc::clone(&memory),
        "D",
        Arc::clone(&events),
    );
    second.wait_entered()?;
    assert_eq!(hold_count(&dir), 2);
    waiter.release_and_join()?;
    second.release_and_join()?;
    drop(pool_a);
    drop(pool_b);
    assert_eq!(ticket_seqs(&dir, "hold")?, [] as [u64; 0]);
    assert_eq!(ticket_seqs(&dir, "wait")?, [] as [u64; 0]);
    assert_eq!(ticket_seqs(&dir, "reg")?, [] as [u64; 0]);
    Ok(())
}

fn exec_entries(log: &str) -> Vec<(String, String)> {
    log.lines()
        .filter_map(|line| {
            let (path, rest) = if let Some(rest) = line.split("execve(\"").nth(1) {
                let (path, rest) = rest.split_once('"')?;
                (path.to_owned(), rest.to_owned())
            } else {
                let rest = line.split("execveat(").nth(1)?.split_once('"')?.1;
                let (path, rest) = rest.split_once('"')?;
                (path.to_owned(), rest.to_owned())
            };
            Some((path, rest))
        })
        .collect()
}

fn run_cli(project: &Path, store: &Path, args: &[&str]) -> TestResult {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let output = fixture_command(&cli, project)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", store)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "cli failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(())
}

fn run_cli_with_policy(project: &Path, store: &Path, policy: &str) -> TestResult {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let output = fixture_command(&cli, project)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", store)
        .env("CRABINARY_STORAGE_POLICY", policy)
        .args(["run", "--locked", "--target-dir=target"])
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "cli failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(())
}

fn run_direct(request: &super::CliRequest) -> TestResult<i32> {
    let options = super::super::inputs::Options::parse(request)?;
    let store = GenerationStore::open(crate::cache::default_store_dir()?)?;
    let policy =
        super::super::policy::AdmittedPolicy::new(&store, request, admitted_config(request)?)?;
    let mut messages = Vec::new();
    let outcome = super::super::dag::execute(request, &options, policy, &mut messages)?;
    Ok(outcome.exit_code)
}

fn force_relink(root: &Path) -> TestResult {
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            force_relink(&path)?;
        } else if path.file_name().is_some_and(|name| name == "linked") {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn link_manifest(store: &Path) -> TestResult<(PathBuf, GenerationManifest)> {
    let generations = store.join("generations");
    let mut found = Vec::new();
    for key_dir in fs::read_dir(&generations)? {
        let key_dir = key_dir?;
        if !key_dir.file_type()?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(key_dir.path())? {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("manifest") {
                continue;
            }
            let manifest = GenerationManifest::decode(&fs::read(&path)?)?;
            let linked = manifest
                .artifacts
                .iter()
                .any(|artifact| artifact.kind == ArtifactKind::Object && artifact.mandatory);
            if linked {
                found.push((path, manifest));
            }
        }
    }
    if found.len() != 1 {
        return Err(format!("expected one link manifest, found {}", found.len()).into());
    }
    match found.pop() {
        Some(value) => Ok(value),
        None => Err("missing link manifest".into()),
    }
}

fn projection_index(manifest: &GenerationManifest) -> Option<usize> {
    manifest
        .artifacts
        .iter()
        .position(|artifact| !artifact.mandatory && artifact.logical_path.contains(QUERY_KIND))
}

fn measure_peak(
    dir: &Path,
    configured: usize,
    memory: &Arc<Mutex<String>>,
    workers: usize,
) -> TestResult<u64> {
    let barrier = Arc::new(Barrier::new(workers));
    let active = Arc::new(AtomicU64::new(0));
    let peak = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let dir = dir.to_owned();
        let memory = Arc::clone(memory);
        let barrier = Arc::clone(&barrier);
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        handles.push(thread::spawn(move || -> std::result::Result<(), String> {
            barrier.wait();
            let pool = PermitPool::in_dir(dir, configured, reader(&memory))
                .map_err(|err| err.to_string())?;
            let guard = pool.acquire().map_err(|err| err.to_string())?;
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(current, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(50));
            active.fetch_sub(1, Ordering::SeqCst);
            drop(guard);
            drop(pool);
            Ok(())
        }));
    }
    for handle in handles {
        let outcome = handle
            .join()
            .map_err(|_| std::io::Error::other("worker panicked"))?;
        outcome.map_err(std::io::Error::other)?;
    }
    Ok(peak.load(Ordering::SeqCst))
}

#[test]
fn warm_cli_run_executes_dag_without_cargo_subprocess() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() -> std::io::Result<()> {
    let public = std::env::current_dir()?.join("target/debug/probe");
    assert_eq!(std::env::args_os().next().as_deref(), Some(public.as_os_str()));
    assert_eq!(std::env::current_exe()?, public.canonicalize()?);
    std::fs::write("ran", b"probe")
}
"#,
    )?;
    run_cli(&p.0, &store, &["run", "--locked", "--target-dir=target"])?;
    fs::remove_file(p.0.join("ran"))?;
    let trace = temp.base.join("exec.trace");
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let explain = temp.base.join("warm-explain.jsonl");
    let explain_arg = format!("--explain-file={}", explain.display());
    let status = fixture_command(Path::new("strace"), &p.0)
        .args(["-f", "-s", "4096", "-e", "trace=execve,execveat", "-o"])
        .arg(&trace)
        .arg(&cli)
        .args(["run", "--locked", "--target-dir=target", &explain_arg])
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", &store)
        .status()?;
    assert!(status.success());
    let log = fs::read_to_string(&trace)?;
    let entries = exec_entries(&log);
    assert_eq!(fs::read(p.0.join("ran"))?, b"probe");
    let mut launches = 0;
    for (path, rest) in &entries {
        let name = Path::new(path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if name == "probe" {
            assert!(rest.contains("target/debug/probe\""), "{path} {rest}");
            launches += 1;
        }
        assert_ne!(name, "cargo", "warm run spawned cargo: {path}");
        if name == "rustc" {
            assert!(
                !rest.contains("--crate-name"),
                "warm run recompiled with rustc: {path} {rest}"
            );
        }
    }
    assert_eq!(launches, 1, "{entries:?}");
    let records = parse_json_lines(&fs::read_to_string(&explain)?)?;
    let decision = |stage: &str| -> Option<String> {
        records
            .iter()
            .find(|record| record.get("stage").and_then(|item| item.as_str()) == Some(stage))
            .and_then(|record| {
                record
                    .get("decision")
                    .and_then(|item| item.as_str())
                    .map(str::to_owned)
            })
    };
    assert_eq!(decision("object").as_deref(), Some("CacheHit"));
    assert_eq!(decision("link").as_deref(), Some("CacheHit"));
    Ok(())
}

#[test]
fn bounded_dag_workers_never_exceed_live_memory_pressure_limit() -> TestResult {
    let temp = PermitDir::new()?;
    let dir = temp.permits.clone();
    let memory = memory_state(PRESSURE_MEM);
    assert_eq!(measure_peak(&dir, 4, &memory, 5)?, 1);
    assert_eq!(hold_count(&dir), 0);
    assert_eq!(ticket_seqs(&dir, "wait")?, [] as [u64; 0]);
    assert_eq!(ticket_seqs(&dir, "hold")?, [] as [u64; 0]);
    assert_eq!(ticket_seqs(&dir, "reg")?, [] as [u64; 0]);
    set_memory(&memory, NORMAL_MEM);
    let peak = measure_peak(&dir, 4, &memory, 5)?;
    assert!(peak <= 4, "peak {peak} exceeded configured limit");
    Ok(())
}

#[test]
fn root_library_outputs_are_materialized_at_expected_target_paths() -> TestResult {
    for (crate_type, expected) in [
        (None, "libprobe.rlib"),
        (Some("staticlib"), "libprobe.a"),
        (Some("cdylib"), "libprobe.so"),
    ] {
        let p = Project::new()?;
        if let Some(crate_type) = crate_type {
            fs::write(
                p.0.join("Cargo.toml"),
                format!(
                    "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[lib]\ncrate-type=['{crate_type}']\n[workspace]\n"
                ),
            )?;
        }
        fs::write(p.0.join("src/lib.rs"), "pub fn value() -> i32 { 7 }\n")?;
        assert_eq!(run_direct(&p.request(CliCommand::Build, &["--lib"]))?, 0);
        let output = p.0.join("target/debug").join(expected);
        assert!(output.is_file(), "missing {}", output.display());
        assert!(fs::metadata(&output)?.len() > 0);
        if crate_type.is_none() {
            assert_eq!(run_direct(&p.request(CliCommand::Check, &["--lib"]))?, 0);
            let rmeta = p.0.join("target/debug/libprobe.rmeta");
            assert!(rmeta.is_file(), "missing {}", rmeta.display());
            assert!(fs::metadata(&rmeta)?.len() > 0);
        }
    }
    Ok(())
}

#[test]
fn mixed_library_build_reports_and_restores_each_requested_output() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[lib]\ncrate-type=['rlib','cdylib']\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        "#[unsafe(no_mangle)] pub extern \"C\" fn probe_value() -> u32 { 7 }",
    )?;
    let dir = p.0.join("target/debug");
    let archive = dir.join("libprobe.rlib");
    let shared = dir.join("libprobe.so");
    for fresh in [false, true] {
        if fresh {
            fs::remove_file(&archive)?;
            let stale = dir.join("libprobe.so.stale");
            std::io::Write::write_all(&mut fs::File::create_new(&stale)?, b"stale")?;
            fs::rename(stale, &shared)?;
        }
        let output = run_cli_output(
            &p.0,
            &store.0,
            &[
                "build",
                "--locked",
                "--lib",
                "--target-dir=target",
                "--message-format=json",
            ],
        )?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let records = parse_json_lines(&String::from_utf8(output.stdout)?)?;
        let artifact = records
            .iter()
            .find(|item| item.get("reason").and_then(Json::as_str) == Some("compiler-artifact"))
            .ok_or("missing library artifact")?;
        let mut paths: Vec<_> = json_strings(artifact.get("filenames"))
            .into_iter()
            .map(PathBuf::from)
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, [archive.clone(), shared.clone()]);
        assert_eq!(artifact.get("fresh").and_then(Json::as_bool), Some(fresh));
        assert!(fs::read(&archive)?.starts_with(b"!<arch>\n"));
        let dynamic = fs::read(&shared)?;
        assert!(dynamic.starts_with(b"\x7fELF"));
        assert!(dynamic.windows(11).any(|name| name == b"probe_value"));
    }
    Ok(())
}

#[test]
fn dead_waiting_ticket_is_reaped_and_next_waiter_advances() -> TestResult {
    let temp = PermitDir::new()?;
    let dir = temp.permits.clone();
    DirBuilder::new().mode(0o700).create(&dir)?;
    let memory = memory_state(NORMAL_MEM);
    let events = Arc::new(Mutex::new(Vec::new()));
    let holder_pool = make_pool(&dir, 1, &memory)?;
    let holder = holder_pool.acquire()?;
    let dead = dir.join("wait-500");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&dead)?;
    let waiter = start_waiter(
        dir.clone(),
        1,
        Arc::clone(&memory),
        "B",
        Arc::clone(&events),
    );
    assert!(wait_until(|| !dead.exists()));
    waiter.assert_not_entered()?;
    drop(holder);
    waiter.wait_entered()?;
    waiter.release_and_join()?;
    drop(holder_pool);
    assert_eq!(ticket_seqs(&dir, "hold")?, [] as [u64; 0]);
    assert_eq!(ticket_seqs(&dir, "wait")?, [] as [u64; 0]);
    Ok(())
}

#[test]
fn link_demand_reads_recomputes_and_publishes_optional_symbol_projection() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    fs::write(
        p.0.join("src/main.rs"),
        "#[unsafe(no_mangle)]\npub extern \"C\" fn crabinary_probe_symbol() -> i32 { 7 }\nfn main() { std::process::exit(crabinary_probe_symbol() - 7); }\n",
    )?;
    run_cli_with_policy(&p.0, &store, "174")?;
    let (_, first) = link_manifest(&store)?;
    let first_index = projection_index(&first).ok_or("missing omission metadata")?;
    assert!(first.artifacts[first_index].optional_omitted);
    assert_eq!(first.artifacts[first_index].blob_digest, SnapshotHash::ZERO);
    force_relink(&p.0.join("target"))?;
    run_cli_with_policy(&p.0, &store, "174")?;
    let (_, admitted) = link_manifest(&store)?;
    let index = projection_index(&admitted).ok_or("missing admitted projection")?;
    let entry = &admitted.artifacts[index];
    assert!(!entry.optional_omitted);
    assert_ne!(entry.blob_digest, SnapshotHash::ZERO);
    let blob = GenerationStore::open(store.clone())?.blob_path(entry.blob_digest);
    let stored = fs::read(blob)?;
    assert!(String::from_utf8_lossy(&stored).contains("crabinary_probe_symbol"));
    Ok(())
}

#[test]
fn projection_policy_and_permit_interfaces_stay_pinned() -> TestResult {
    assert_eq!(QUERY_KIND, "optional_symbol_names");
    let ledger = PolicySampleLedger::new(8);
    let second = ledger.snapshot_for_build(CachePolicyKind::SecondRequest174);
    assert!(!second.decide(QUERY_KIND, 0, 0).should_store);
    assert!(second.decide(QUERY_KIND, 0, 1).should_store);
    let fixed = ledger.snapshot_for_build(CachePolicyKind::Fixed33);
    assert!(!fixed.decide(QUERY_KIND, 0, 5).should_store);
    let grant = TrustGrant::with_capabilities(PathBuf::from("/ws"), TrustGrant::BUILD_SCRIPTS);
    assert!(grant.allows_build_scripts());
    assert!(!grant.allows_proc_macros());
    assert!(!WorkspaceTrust::default().is_trusted());
    let p = Project::new()?;
    let request = p.request(CliCommand::Check, &[]);
    let key = crate::execution::coordinator_key(&request)?;
    let key_clone = key.clone();
    assert_eq!(key_clone, key);
    assert!(key.check_only);
    let temp = PermitDir::new()?;
    let memory = memory_state(NORMAL_MEM);
    let pool = make_pool(&temp.permits, 1, &memory)?;
    assert_eq!(pool.live_limit()?, 1);
    let guard = pool.acquire()?;
    assert_eq!(hold_count(&temp.permits), 1);
    drop(guard);
    Ok(())
}

#[test]
fn a_scriptless_check_only_reuses_the_same_trust_grant() -> TestResult {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    let store = GenerationStore::open(scratch.0.join("store"))?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() {}")?;
    let mut request = p.request(CliCommand::Check, &[]);
    for (capabilities, expected) in [
        (TrustGrant::ALL, ReuseDecision::RecomputedCacheMiss),
        (
            TrustGrant::BUILD_SCRIPTS,
            ReuseDecision::RecomputedCacheMiss,
        ),
        (TrustGrant::BUILD_SCRIPTS, ReuseDecision::CacheHit),
        (TrustGrant::ALL, ReuseDecision::CacheHit),
    ] {
        request.trust =
            WorkspaceTrust::Trusted(TrustGrant::with_capabilities(p.0.clone(), capabilities));
        let options = inputs::Options::parse(&request)?;
        let policy = super::super::policy::AdmittedPolicy::new(
            &store,
            &request,
            admitted_config(&request)?,
        )?;
        let mut messages = Vec::new();
        let outcome = super::super::dag::execute(&request, &options, policy, &mut messages)?;
        assert_eq!(
            outcome.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&messages)
        );
        let semantic = outcome
            .explanations
            .iter()
            .find(|r| r.stage == "semantic")
            .ok_or("missing semantic record")?;
        assert_eq!(semantic.decision, expected);
    }
    Ok(())
}

#[test]
fn a_post_analysis_abi_fallback_is_published_as_reference() -> TestResult {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        "pub extern \"C\" fn exported() -> i32 { 23 }",
    )?;
    run_cli(&p.0, &scratch.0, &["build", "--locked", "--lib"])?;
    let manifest = host_library_manifest(&scratch.0)?;
    assert_eq!(
        manifest.codegen_path,
        crate::adapter::CodegenPath::Reference(crate::adapter::FallbackReason::ExternalAbiBoundary)
    );
    Ok(())
}

#[test]
fn a_changed_library_is_not_a_cause_for_a_cold_binary() -> TestResult {
    let (p, temp, lib, store) = warmed_project()?;
    fs::write(lib, "pub fn answer() -> u64 { 7 }")?;
    fs::create_dir_all(p.0.join("src/bin"))?;
    fs::write(p.0.join("src/bin/newcomer.rs"), "fn main() {}")?;
    let report = temp.base.join("cold.jsonl");
    run_cli(
        &p.0,
        &store,
        &[
            "build",
            "--locked",
            "--bin=newcomer",
            "--target-dir=target",
            &format!("--explain-file={}", report.display()),
        ],
    )?;
    let records = parse_json_lines(&fs::read_to_string(report)?)?;
    assert!(records.iter().any(|r| {
        r.get("first_changed_input")
            .and_then(Json::as_str)
            .is_some_and(|key| key.ends_with("src/lib.rs"))
    }));
    for stage in ["object", "link"] {
        let record = records
            .iter()
            .find(|record| {
                record.get("stage").and_then(Json::as_str) == Some(stage)
                    && json_strings(record.get("change_path"))
                        .last()
                        .is_some_and(|s| s == "newcomer")
            })
            .ok_or("missing cold binary record")?;
        assert!(record.get("first_changed_input").is_some_and(Json::is_null));
        assert_eq!(json_strings(record.get("change_path")), ["newcomer"]);
    }
    Ok(())
}

#[test]
fn a_cold_link_includes_the_configured_linkers_wait() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}")?;
    let linker = temp.base.join("slow-cc");
    fs::write(&linker, "#!/bin/sh\nsleep 0.25\nexec cc \"$@\"\n")?;
    fs::set_permissions(&linker, fs::Permissions::from_mode(0o700))?;
    let cli = cli_binary()?;
    let report = temp.base.join("elapsed.jsonl");
    let start = Instant::now();
    let output = fixture_command(&cli, &p.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .env("CRABINARY_STORE_DIR", temp.base.join("store"))
        .env("RUSTFLAGS", format!("-Clinker={}", linker.display()))
        .args(["build", "--locked", "--target-dir=target"])
        .arg(format!("--explain-file={}", report.display()))
        .output()?;
    let elapsed = start.elapsed();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = parse_json_lines(&fs::read_to_string(report)?)?;
    let stage_time = |stage| {
        records
            .iter()
            .find(|r| r.get("stage").and_then(Json::as_str) == Some(stage))
            .and_then(|r| r.get("elapsed_time_ns"))
            .and_then(Json::as_u64)
            .map(Duration::from_nanos)
            .ok_or("missing stage duration")
    };
    let link = stage_time("link")?;
    assert!(link >= Duration::from_millis(250), "{link:?}");
    assert!(link + stage_time("object")? <= elapsed);
    Ok(())
}

#[test]
fn build_script_child_environment_omits_storage_policy_control() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    fs::write(
        p.0.join("build.rs"),
        "fn main() {\n    assert!(std::env::var_os(\"CRABINARY_STORAGE_POLICY\").is_none(), \"policy control leaked\");\n    println!(\"cargo::rustc-env=PROBE_POLICY=clean\");\n}\n",
    )?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() {\n    if env!(\"PROBE_POLICY\") != \"clean\" { std::process::exit(2); }\n}\n",
    )?;
    run_cli_with_policy(&p.0, &store, "33")?;
    Ok(())
}

fn run_cli_output(project: &Path, store: &Path, args: &[&str]) -> TestResult<std::process::Output> {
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

fn parse_json_lines(text: &str) -> TestResult<Vec<Json>> {
    let mut values = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        values.push(parse_json(line).map_err(|err| format!("invalid json line `{line}`: {err}"))?);
    }
    Ok(values)
}

fn is_explanation_record(value: &Json) -> bool {
    value
        .get("decision")
        .and_then(|item| item.as_str())
        .is_some()
        && value.get("reason").is_none_or(Json::is_null)
}

fn json_strings(value: Option<&Json>) -> Vec<String> {
    value
        .and_then(Json::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
}

fn assert_probe_bin_target(target: &Json) -> TestResult {
    assert_eq!(
        target.get("name").and_then(|item| item.as_str()),
        Some("probe")
    );
    let kinds = target
        .get("kind")
        .and_then(|item| item.as_array())
        .ok_or("missing target kind array")?;
    assert!(kinds.iter().any(|kind| kind.as_str() == Some("bin")));
    assert!(
        target
            .get("crate_types")
            .and_then(|item| item.as_array())
            .is_some_and(|types| !types.is_empty())
    );
    let src = target
        .get("src_path")
        .and_then(|item| item.as_str())
        .ok_or("missing src_path")?;
    assert!(src.ends_with("src/main.rs") && Path::new(src).is_absolute());
    Ok(())
}

#[test]
fn cargo_json_build_emits_fresh_and_materialized_executable_artifact() -> TestResult {
    let p = Project::new()?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(0); }\n",
    )?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let args = [
        "build",
        "--locked",
        "--target-dir=target",
        "--message-format=json",
    ];
    let first = run_cli_output(&p.0, &store, &args)?;
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(first.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("compiler-artifact"), "stderr: {stderr}");
    let lines = parse_json_lines(&String::from_utf8_lossy(&first.stdout))?;
    let artifact = lines
        .iter()
        .find(|value| {
            value.get("reason").and_then(|item| item.as_str()) == Some("compiler-artifact")
        })
        .ok_or("missing compiler-artifact record")?;
    let target = artifact
        .get("target")
        .ok_or("missing compiler-artifact target")?;
    assert_probe_bin_target(target)?;
    assert!(
        artifact
            .get("package_id")
            .and_then(|item| item.as_str())
            .is_some_and(|id| id.starts_with("probe 0.1.0 ("))
    );
    assert!(
        artifact
            .get("features")
            .and_then(|item| item.as_array())
            .is_some()
    );
    assert!(
        artifact
            .get("profile")
            .and_then(|profile| profile.get("opt_level"))
            .and_then(|item| item.as_str())
            .is_some()
    );
    let exe = artifact
        .get("executable")
        .and_then(|item| item.as_str())
        .ok_or("missing executable")?;
    assert_eq!(Path::new(exe), p.0.join("target/debug/probe"));
    assert!(Path::new(exe).is_file());
    assert!(
        json_strings(artifact.get("filenames"))
            .iter()
            .any(|name| name == exe)
    );
    assert_eq!(artifact.get("fresh").and_then(Json::as_bool), Some(false));

    let second = run_cli_output(&p.0, &store, &args)?;
    assert!(second.status.success());
    let second_lines = parse_json_lines(&String::from_utf8_lossy(&second.stdout))?;
    let rebuilt = second_lines
        .iter()
        .find(|value| {
            value.get("reason").and_then(|item| item.as_str()) == Some("compiler-artifact")
        })
        .ok_or("missing second compiler-artifact record")?;
    assert_eq!(
        rebuilt.get("executable").and_then(|item| item.as_str()),
        Some(exe)
    );
    assert_eq!(rebuilt.get("fresh").and_then(Json::as_bool), Some(true));
    Ok(())
}

#[test]
fn cargo_json_build_reports_compiler_diagnostic_code_with_exit_101() -> TestResult {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn answer() -> i32 { 42 }\n")?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { let _value: i32 = \"mismatch\"; let _ = probe::answer(); }\n",
    )?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let output = run_cli_output(
        &p.0,
        &store,
        &[
            "build",
            "--locked",
            "--target-dir=target",
            "--message-format=json",
        ],
    )?;
    assert_eq!(output.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("mismatched types"), "stderr: {stderr}");
    assert!(!stderr.contains("\"reason\""), "stderr: {stderr}");
    let lines = parse_json_lines(&String::from_utf8_lossy(&output.stdout))?;
    let artifact = lines
        .iter()
        .find(|value| {
            value.get("reason").and_then(|item| item.as_str()) == Some("compiler-artifact")
                && value
                    .get("target")
                    .and_then(|target| target.get("kind"))
                    .and_then(Json::as_array)
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("lib")))
        })
        .ok_or("missing library compiler-artifact record")?;
    assert!(artifact.get("executable").is_none_or(Json::is_null));
    assert_ne!(json_strings(artifact.get("filenames")), [] as [String; 0]);
    let message = lines
        .iter()
        .find(|value| {
            value.get("reason").and_then(|item| item.as_str()) == Some("compiler-message")
        })
        .ok_or("missing compiler-message record")?;
    let detail = message
        .get("message")
        .ok_or("missing compiler message detail")?;
    assert_eq!(
        detail
            .get("code")
            .and_then(|code| code.get("code"))
            .and_then(|item| item.as_str()),
        Some("E0308")
    );
    let primary = detail
        .get("spans")
        .and_then(Json::as_array)
        .and_then(|spans| {
            spans
                .iter()
                .find(|s| s.get("is_primary").and_then(Json::as_bool) == Some(true))
        })
        .ok_or("missing primary compiler span")?;
    let file = primary
        .get("file_name")
        .and_then(Json::as_str)
        .ok_or("missing source file")?;
    assert!(Path::new(file).ends_with("src/main.rs"));
    let source = fs::read(p.0.join("src/main.rs"))?;
    let offset = |field: &str| primary.get(field).and_then(Json::as_u64);
    let start = usize::try_from(offset("byte_start").ok_or("missing byte start")?)?;
    let end = usize::try_from(offset("byte_end").ok_or("missing byte end")?)?;
    assert_eq!(source.get(start..end), Some(b"\"mismatch\"".as_slice()));
    assert_eq!(
        detail.get("level").and_then(|item| item.as_str()),
        Some("error")
    );
    assert!(
        detail
            .get("rendered")
            .and_then(|item| item.as_str())
            .is_some_and(
                |rendered| rendered.contains("E0308") && rendered.contains("mismatched types")
            )
    );
    assert!(
        detail
            .get("message")
            .and_then(|item| item.as_str())
            .is_some_and(|text| text.contains("mismatched types"))
    );
    assert_eq!(
        message
            .get("target")
            .and_then(|target| target.get("name"))
            .and_then(|item| item.as_str()),
        Some("probe")
    );
    Ok(())
}

#[test]
fn json_run_flushes_records_before_child_and_replays_warning_spans() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() {\n    let unused_value = 1;\n    println!(\"program output\");\n}\n",
    )?;
    let mut initial = None;
    for fresh in [false, true] {
        let output = run_cli_output(
            &p.0,
            &store.0,
            &[
                "run",
                "--locked",
                "--target-dir=target",
                "--message-format=json",
            ],
        )?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = std::str::from_utf8(&output.stdout)?;
        let records = parse_json_lines(
            text.strip_suffix("program output\n")
                .ok_or("child was not last")?,
        )?;
        assert_eq!(
            records
                .last()
                .and_then(|r| r.get("reason"))
                .and_then(Json::as_str),
            Some("build-finished")
        );
        assert_eq!(
            records
                .iter()
                .filter(|r| r.get("reason").and_then(Json::as_str) == Some("build-finished"))
                .count(),
            1
        );
        assert!(
            records
                .iter()
                .any(|r| r.get("fresh").and_then(Json::as_bool) == Some(fresh))
        );
        let warning = records
            .iter()
            .filter_map(|r| r.get("message"))
            .find(|message| {
                message
                    .get("code")
                    .and_then(|code| code.get("code"))
                    .and_then(Json::as_str)
                    == Some("unused_variables")
            })
            .ok_or("missing unused variable diagnostic")?;
        let spans = warning
            .get("spans")
            .and_then(Json::as_array)
            .ok_or("missing spans")?;
        assert!(spans.iter().any(
            |span| span.get("line_start").and_then(Json::as_u64) == Some(2)
                && span.get("column_start").and_then(Json::as_u64) == Some(9)
        ));
        if let Some(first) = initial.as_ref() {
            assert_eq!(warning, first);
        } else {
            initial = Some(warning.clone());
        }
    }
    Ok(())
}

#[test]
fn cargo_json_build_reports_executable_and_error_code_in_one_stream() -> TestResult {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("src/bin"))?;
    fs::write(p.0.join("src/bin/good.rs"), "fn main() {}\n")?;
    fs::write(
        p.0.join("src/bin/bad.rs"),
        "fn main() { let _value: i32 = \"mismatch\"; }\n",
    )?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let output = run_cli_output(
        &p.0,
        &store,
        &[
            "build",
            "--locked",
            "--jobs=1",
            "--bin=good",
            "--bin=bad",
            "--target-dir=target",
            "--message-format=json",
        ],
    )?;
    assert_eq!(output.status.code(), Some(101));
    let lines = parse_json_lines(&String::from_utf8_lossy(&output.stdout))?;
    let artifact = lines
        .iter()
        .find(|value| {
            value.get("reason").and_then(|item| item.as_str()) == Some("compiler-artifact")
                && value
                    .get("target")
                    .and_then(|target| target.get("name"))
                    .and_then(|item| item.as_str())
                    == Some("good")
                && value
                    .get("executable")
                    .and_then(|item| item.as_str())
                    .is_some_and(|exe| Path::new(exe).is_file())
        })
        .ok_or("missing good compiler-artifact record")?;
    let exe = artifact
        .get("executable")
        .and_then(|item| item.as_str())
        .ok_or("missing executable")?;
    assert!(Path::new(exe).is_file(), "missing executable {exe}");
    let message_record = lines
        .iter()
        .find(|value| {
            value.get("reason").and_then(|item| item.as_str()) == Some("compiler-message")
                && value
                    .get("message")
                    .and_then(|message| message.get("code"))
                    .and_then(|code| code.get("code"))
                    .and_then(|item| item.as_str())
                    == Some("E0308")
                && value
                    .get("message")
                    .and_then(|message| message.get("level"))
                    .and_then(|item| item.as_str())
                    == Some("error")
                && value
                    .get("target")
                    .and_then(|target| target.get("name"))
                    .and_then(|item| item.as_str())
                    == Some("bad")
        })
        .ok_or("missing E0308 compiler-message record")?;
    assert!(
        message_record
            .get("package_id")
            .and_then(|item| item.as_str())
            .is_some(),
        "missing compiler-message package_id"
    );
    Ok(())
}

#[test]
fn explain_file_without_explain_keeps_stdout_free_of_explanations() -> TestResult {
    let p = Project::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}\n")?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let explain_path = temp.base.join("only.jsonl");
    let explain_arg = format!("--explain-file={}", explain_path.display());
    let output = run_cli_output(
        &p.0,
        &store,
        &[
            "run",
            "--locked",
            "--target-dir=target",
            "--message-format=json",
            &explain_arg,
        ],
    )?;
    let stderr_text = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "stderr: {stderr_text}");
    let stdout_text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stdout = parse_json_lines(&stdout_text)?;
    assert!(!stdout.is_empty(), "stdout: {stdout_text}");
    assert!(
        stdout.iter().all(|value| value.get("reason").is_some()),
        "stdout: {stdout_text}"
    );
    assert!(
        !stdout.iter().any(is_explanation_record),
        "stdout: {stdout_text}"
    );
    assert!(!stderr_text.contains("decision"), "stderr: {stderr_text}");
    assert!(!stderr_text.contains("cause="), "stderr: {stderr_text}");
    let file_text = fs::read_to_string(&explain_path)?;
    assert!(!file_text.trim().is_empty(), "explain file: {file_text}");
    let records = parse_json_lines(&file_text)?;
    assert!(!records.is_empty(), "explain file: {file_text}");
    assert!(
        records.iter().all(is_explanation_record),
        "explain file: {file_text}"
    );
    Ok(())
}

#[test]
fn explain_streams_keep_human_machine_and_file_records_separate() -> TestResult {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn answer() -> i32 { 42 }\n")?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(if probe::answer() == 42 { 0 } else { 1 }); }\n",
    )?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let explain_path = temp.base.join("explain.jsonl");
    let explain_arg = format!("--explain-file={}", explain_path.display());
    let output = run_cli_output(
        &p.0,
        &store,
        &[
            "run",
            "--locked",
            "--target-dir=target",
            "--message-format=json",
            "--explain",
            &explain_arg,
        ],
    )?;
    let stderr_text = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "stderr: {stderr_text}");
    let stdout_text = String::from_utf8_lossy(&output.stdout).into_owned();
    let file_text = fs::read_to_string(&explain_path)?;
    let stdout = parse_json_lines(&stdout_text)?;
    assert!(stdout.iter().any(|value| {
        value.get("reason").and_then(|item| item.as_str()) == Some("compiler-artifact")
    }));
    assert!(
        !stdout.iter().any(is_explanation_record),
        "stdout: {stdout_text}"
    );
    assert!(
        stdout.iter().all(|value| value.get("reason").is_some()),
        "stdout: {stdout_text}"
    );
    assert!(!stdout_text.contains("cause="), "stdout: {stdout_text}");
    assert!(
        stderr_text.contains("cause=unknown"),
        "stderr: {stderr_text}"
    );
    assert!(
        !stderr_text.contains("\"decision\""),
        "stderr: {stderr_text}"
    );
    assert!(!stderr_text.contains("\"reason\""), "stderr: {stderr_text}");
    let file_lines: Vec<String> = file_text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    assert!(!file_lines.is_empty(), "explain file: {file_text}");
    for value in parse_json_lines(&file_text)? {
        assert!(is_explanation_record(&value));
        assert!(value.get("first_changed_input").is_some());
        for field in [
            "request_id",
            "unit_id",
            "stage",
            "change_path",
            "decision",
            "cpu_time_ns",
            "elapsed_time_ns",
            "additional_bytes",
        ] {
            assert!(
                !value.get(field).is_none_or(Json::is_null),
                "missing field {field}"
            );
        }
    }
    Ok(())
}

fn warmed_project() -> TestResult<(Project, PermitDir, PathBuf, PathBuf)> {
    let p = Project::new()?;
    let lib = p.0.join("src/lib.rs");
    fs::write(&lib, "pub fn answer() -> i32 { 42 }\n")?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { let _ = probe::answer(); }\n",
    )?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let warm = run_cli_output(&p.0, &store, &["run", "--locked", "--target-dir=target"])?;
    assert!(
        warm.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&warm.stderr)
    );
    Ok((p, temp, lib, store))
}

#[test]
fn explain_reports_real_changed_cause_in_machine_and_human_streams() -> TestResult {
    let (p, temp, lib, store) = warmed_project()?;
    fs::write(&lib, "pub fn answer() -> i32 { 7 }\n")?;
    let first_path = temp.base.join("first.jsonl");
    let first_arg = format!("--explain-file={}", first_path.display());
    let changed = run_cli_output(
        &p.0,
        &store,
        &[
            "run",
            "--locked",
            "--target-dir=target",
            "--message-format=json",
            "--explain",
            &first_arg,
        ],
    )?;
    let stderr_text = String::from_utf8_lossy(&changed.stderr).into_owned();
    assert!(changed.status.success(), "stderr: {stderr_text}");
    let stdout_text = String::from_utf8_lossy(&changed.stdout).into_owned();
    let file_text = fs::read_to_string(&first_path)?;
    let records = parse_json_lines(&file_text)?;
    let caused = records
        .iter()
        .find(|value| {
            value
                .get("first_changed_input")
                .and_then(|item| item.as_str())
                .is_some_and(|cause| cause.contains("src/lib.rs"))
        })
        .ok_or("missing record with a real changed cause")?;
    let cause = caused
        .get("first_changed_input")
        .and_then(|item| item.as_str())
        .ok_or("missing cause")?;
    let path = json_strings(caused.get("change_path"));
    assert_eq!(path.first().map(String::as_str), Some(cause));
    assert_eq!(path.last().map(String::as_str), Some("probe"));
    assert!(path.len() >= 2);
    assert!(
        stderr_text.contains(&format!("cause={cause}")),
        "stderr: {stderr_text}"
    );
    assert!(
        !stderr_text.contains("change_path="),
        "stderr: {stderr_text}"
    );
    assert!(!stderr_text.contains("\"decision\""));
    let stdout = parse_json_lines(&stdout_text)?;
    assert!(
        !stdout.iter().any(is_explanation_record),
        "stdout: {stdout_text}"
    );
    assert!(!stdout_text.contains("cause="));
    Ok(())
}

#[test]
fn explain_full_includes_changed_cause_and_full_change_path() -> TestResult {
    let (p, temp, lib, store) = warmed_project()?;
    fs::write(&lib, "pub fn answer() -> i32 { 9 }\n")?;
    let full_path = temp.base.join("full.jsonl");
    let full_arg = format!("--explain-file={}", full_path.display());
    let full = run_cli_output(
        &p.0,
        &store,
        &[
            "run",
            "--locked",
            "--target-dir=target",
            "--explain=full",
            &full_arg,
        ],
    )?;
    let full_stderr = String::from_utf8_lossy(&full.stderr).into_owned();
    assert!(full.status.success(), "stderr: {full_stderr}");
    assert!(
        full_stderr.lines().any(|line| line.contains("change_path=")
            && line.contains("src/lib.rs")
            && line.contains("->")),
        "stderr: {full_stderr}"
    );
    let full_text = fs::read_to_string(&full_path)?;
    assert!(full_text.lines().any(|line| {
        parse_json(line).is_ok_and(|value| {
            is_explanation_record(&value)
                && value
                    .get("change_path")
                    .and_then(Json::as_array)
                    .is_some_and(|items| items.len() >= 2)
        })
    }));
    Ok(())
}

#[test]
fn explain_file_refuses_preexisting_path_without_overwriting() -> TestResult {
    let p = Project::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}\n")?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let explain_path = temp.base.join("existing.jsonl");
    fs::write(&explain_path, "keep\n")?;
    let explain_arg = format!("--explain-file={}", explain_path.display());
    let output = run_cli_output(
        &p.0,
        &store,
        &["run", "--locked", "--target-dir=target", &explain_arg],
    )?;
    assert_eq!(output.status.code(), Some(101));
    assert_eq!(fs::read_to_string(&explain_path)?, "keep\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("explain file already exists"),
        "stderr: {stderr}"
    );
    Ok(())
}

fn window_observation(
    key: SnapshotHash,
    scope: SnapshotHash,
    event: DemandEvent,
    token: u64,
) -> DemandObservation {
    DemandObservation {
        key,
        scope,
        query_kind: QUERY_KIND,
        build_token: token,
        event,
        stored: matches!(event, DemandEvent::FirstDemand { stored: true }),
        encoded_projection_bytes: 16,
        recompute_cpu_ns: None,
        validate_read_cpu_ns: None,
        maintenance_cpu_ns: 0,
        additional_physical_bytes: None,
    }
}

fn calibrate_window_bucket(store: &GenerationStore, bucket: u8) -> TestResult {
    let key = SnapshotHash::hash_bytes(b"scheduler-window-calibration");
    let scope = SnapshotHash::hash_bytes(b"scheduler-window-scope");
    let mut first = window_observation(key, scope, DemandEvent::FirstDemand { stored: true }, 1);
    first.encoded_projection_bytes = 1_usize << bucket;
    first.recompute_cpu_ns = Some(1_000);
    first.validate_read_cpu_ns = Some(100);
    assert!(super::super::policy::observe_demand(store, &first)?.window_started);
    let closed = super::super::policy::observe_demand(
        store,
        &window_observation(key, scope, DemandEvent::Invalidation, 0),
    )?;
    assert!(closed.window_completed);
    Ok(())
}

#[test]
fn first_link_demand_opens_policy_window_and_records_unused_request() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store_path = temp.base.join("store");
    fs::write(
        p.0.join("src/main.rs"),
        "#[unsafe(no_mangle)]\npub extern \"C\" fn crabinary_window_probe() -> i32 { 5 }\nfn main() { std::process::exit(crabinary_window_probe() - 5); }\n",
    )?;
    run_cli_with_policy(&p.0, &store_path, "173")?;
    let store = GenerationStore::open(store_path.clone())?;
    let (_, manifest) = link_manifest(&store_path)?;
    let root = p.0.canonicalize()?;
    let trust = WorkspaceTrust::Trusted(TrustGrant::full(root.clone()));
    let key = ProjectionKey::new(
        TOOL,
        &trust,
        SymbolOwnership::from_i10(&manifest.i10),
        object_identities(&manifest.artifacts),
    );
    let identity = key.digest();
    let mut objects = Vec::new();
    for entry in &manifest.artifacts {
        if entry.kind == ArtifactKind::Object && entry.mandatory && !entry.optional_omitted {
            objects.push(fs::read(store.blob_path(entry.blob_digest))?);
        }
    }
    let refs: Vec<&[u8]> = objects.iter().map(Vec::as_slice).collect();
    let projection = SymbolProjection::recompute(&key, &refs)?;
    let request = CliRequest {
        command: CliCommand::Run,
        workspace_root: root,
        args: vec!["--locked".to_owned(), "--target-dir=target".to_owned()],
        trust,
    };
    let scope = super::super::policy::AdmittedPolicy::from_kind(
        &store,
        CachePolicyKind::CpuPerByte173,
        &request,
        admitted_child_config(&request, &store_path, "173")?,
    )?
    .scope();
    run_cli_with_policy(&p.0, &store_path, "173")?;
    assert_eq!(link_manifest(&store_path)?.1.unit_id, manifest.unit_id);
    calibrate_window_bucket(&store, size_class(projection.as_bytes().len()))?;
    let mut completed_at = None;
    for step in 1..=DEMAND_WINDOW_REQUESTS {
        let outcome = super::super::policy::observe_unit_demand(
            &store,
            manifest.unit_id,
            window_observation(
                identity,
                scope,
                DemandEvent::UnusedRequest,
                u64::from(step) + 1_000,
            ),
        )?;
        assert!(
            !outcome.window_started,
            "first link demand did not open a demand window"
        );
        if outcome.window_completed {
            completed_at = Some(step);
            let sample = outcome.sample.ok_or("closed window produced no sample")?;
            assert!(
                sample.expected_uses_h.abs() < 1e-12,
                "unused request was credited with H={}",
                sample.expected_uses_h
            );
            break;
        }
    }
    assert_eq!(
        completed_at,
        Some(DEMAND_WINDOW_REQUESTS - 1),
        "unused link hit was not recorded"
    );
    Ok(())
}

#[test]
fn identical_regenerated_generator_output_republishes_without_self_lease_conflict() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() {
    use std::{env, fs, path::PathBuf};
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::create_dir_all(&out).unwrap();
    let file = out.join("value.rs");
    fs::write("generated", file.to_str().unwrap()).unwrap();
    fs::write(file, "21").unwrap();
}"#,
    )?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() { std::process::exit(include!(concat!(env!("OUT_DIR"), "/value.rs"))); }"#,
    )?;
    let args = ["run", "--locked", "--target-dir=target"];
    let first = run_cli_output(&p.0, &store, &args)?;
    assert_eq!(
        first.status.code(),
        Some(21),
        "first run stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let generated = fs::read_to_string(p.0.join("generated"))?;
    fs::remove_file(&generated)?;
    let second = run_cli_output(&p.0, &store, &args)?;
    assert_eq!(
        second.status.code(),
        Some(21),
        "second run stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    Ok(())
}

#[test]
fn transitive_dependency_build_script_link_directives_reach_final_link() -> TestResult {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("sys/src"))?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nmid={path='mid'}\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"mid\"\nversion = \"0.1.0\"\ndependencies = [\"sys\"]\n\n[[package]]\nname = \"probe\"\nversion = \"0.1.0\"\ndependencies = [\"mid\"]\n\n[[package]]\nname = \"sys\"\nversion = \"0.1.0\"\n",
    )?;
    fs::write(
        p.0.join("sys/Cargo.toml"),
        "[package]\nname='sys'\nversion='0.1.0'\nedition='2024'\nbuild='build.rs'\n",
    )?;
    fs::write(
        p.0.join("sys/native.rs"),
        "#[unsafe(no_mangle)]\npub extern \"C\" fn native_answer() -> i32 { 37 }\n",
    )?;
    fs::write(
        p.0.join("sys/build.rs"),
        r#"fn main() { let out = std::env::var("OUT_DIR").unwrap_or_default(); let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned()); let archive = format!("{out}/libnative.so"); let built = std::process::Command::new(rustc).args(["--edition=2024", "--crate-type=cdylib", "-o", &archive, "native.rs"]).status(); if !built.is_ok_and(|status| status.success()) { std::process::exit(1); } println!("cargo::rustc-link-search=native={out}"); println!("cargo::rustc-link-lib=dylib=native"); }"#,
    )?;
    fs::write(
        p.0.join("sys/src/lib.rs"),
        "unsafe extern \"C\" { fn native_answer() -> i32; }\npub fn answer() -> i32 {\n    // SAFETY: native_answer is provided by the static library that sys/build.rs links and takes no arguments.\n    unsafe { native_answer() }\n}\n",
    )?;
    fs::create_dir_all(p.0.join("mid/src"))?;
    fs::write(
        p.0.join("mid/Cargo.toml"),
        "[package]\nname='mid'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nsys={path='../sys'}\n",
    )?;
    fs::write(
        p.0.join("mid/src/lib.rs"),
        "pub fn answer() -> i32 { sys::answer() }\n",
    )?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(mid::answer()); }\n",
    )?;
    let outcome = execute_cli_command(&p.request(CliCommand::Build, &["--message-format=json"]))?;
    assert_eq!(outcome.exit_code, 0);
    assert!(p.0.join("target/debug/probe").is_file());
    Ok(())
}

fn pin_generation_locks(store: &Path) -> TestResult<Vec<fs::File>> {
    let generations = store.join("generations");
    let mut pins = Vec::new();
    if !generations.is_dir() {
        return Ok(pins);
    }
    for key_dir in fs::read_dir(&generations)? {
        let key_dir = key_dir?;
        if !key_dir.file_type()?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(key_dir.path())? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("lock") {
                continue;
            }
            let file = OpenOptions::new().read(true).open(&path)?;
            rustix::fs::flock(&file, FlockOperation::LockShared).map_err(std::io::Error::from)?;
            pins.push(file);
        }
    }
    Ok(pins)
}

fn run_policy_cli(
    project: &Path,
    store: &Path,
    args: &[&str],
    policy: &str,
) -> TestResult<std::process::Output> {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let output = fixture_command(&cli, project)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", store)
        .env("CRABINARY_STORAGE_POLICY", policy)
        .args(args)
        .output()?;
    Ok(output)
}

#[test]
fn a_matching_mandatory_winner_is_adopted_while_a_reader_pins_it() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store = temp.base.join("store");
    let cli = cli_binary()?;
    let wrapper = temp.base.join("adapter");
    let winner = temp.base.join("winner");
    let publish = temp.base.join("publish");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
if test -f "$WINNER" && test -d "$CARGO_BUILD_BUILD_DIR"/debug/deps/*-native; then
    mv "$WINNER" "$(cat "$PUBLISH")"
fi
exec "$REAL_ADAPTER" "$@"
"#,
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700))?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() -> u8 { 17 }")?;
    let objects = temp.base.join("objects");
    let build = || -> TestResult {
        let output = fixture_command(&cli, &p.0)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &wrapper)
            .env("CRABINARY_STORE_DIR", &store)
            .env("REAL_ADAPTER", adapter_binary()?)
            .env("WINNER", &winner)
            .env("PUBLISH", &publish)
            .env("CARGO_BUILD_BUILD_DIR", &objects)
            .args(["build", "--lib", "--locked", "--target-dir=target"])
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    };
    build()?;
    let manifest = host_library_manifest(&store)?;
    let path =
        GenerationStore::open(store.clone())?.manifest_path(manifest.k1, manifest.generation_key());
    let pins = pin_generation_locks(&store)?;
    assert!(!pins.is_empty());
    fs::write(&publish, path.as_os_str().as_encoded_bytes())?;
    let published = fs::read(&path)?;
    fs::rename(&path, &winner)?;
    fs::remove_dir_all(&objects)?;
    fs::remove_file(p.0.join("target/debug/libprobe.rlib"))?;
    build()?;
    assert!(!winner.exists());
    assert_eq!(fs::read(&path)?, published);
    assert!(fs::metadata(p.0.join("target/debug/libprobe.rlib"))?.len() > 0);
    Ok(())
}

#[test]
fn projection_publication_yields_to_concurrent_reader_without_failing_build() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let lib = p.0.join("src/lib.rs");
    let original = "#[inline(never)] pub fn value() -> i32 { 13 }";
    fs::write(&lib, original)?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn main() { std::process::exit(probe::value()); }",
    )?;
    let args = ["run", "--locked", "--target-dir=target"];
    let plain = run_policy_cli(&p.0, &store.0, &args, "174")?;
    assert_eq!(
        plain.status.code(),
        Some(13),
        "first run stderr: {}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let pins = pin_generation_locks(&store.0)?;
    fs::write(&lib, original.replace("13", "17"))?;
    let changed = run_policy_cli(&p.0, &store.0, &args, "174")?;
    drop(pins);
    assert_eq!(
        changed.status.code(),
        Some(17),
        "second run stderr: {}",
        String::from_utf8_lossy(&changed.stderr)
    );
    Ok(())
}

#[test]
fn generated_input_reaches_library_and_binary_under_split_roots() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let build = temp.base.join("intermediate");
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() {
        println!("cargo::rerun-if-changed=number");
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        std::fs::copy("number", out.join("value.rs")).unwrap();
        std::fs::write("observed", out.as_os_str().as_encoded_bytes()).unwrap();
    }"#,
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        r#"pub const NUMBER: i32 = include!(concat!(env!("OUT_DIR"), "/value.rs"));"#,
    )?;
    fs::create_dir_all(p.0.join("src/bin"))?;
    fs::write(
        p.0.join("src/bin/client.rs"),
        "fn main() { std::process::exit(probe::NUMBER); }",
    )?;
    for number in [13, 17] {
        fs::write(p.0.join("number"), number.to_string())?;
        let report = temp.base.join(format!("{number}.jsonl"));
        let output = fixture_command(&cli, &p.0)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &adapter)
            .env("CRABINARY_STORE_DIR", temp.base.join("store"))
            .env("CARGO_BUILD_BUILD_DIR", &build)
            .args(["run", "--locked", "--target-dir=final", "--bin=client"])
            .arg(format!("--explain-file={}", report.display()))
            .output()?;
        assert_eq!(
            output.status.code(),
            Some(number),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(Path::new(&fs::read_to_string(p.0.join("observed"))?).starts_with(&build));
        assert!(build.join("debug/deps").is_dir());
        assert!(p.0.join("final/debug/client").is_file());
        assert!(!p.0.join("final/debug/deps").exists());
        let records = parse_json_lines(&fs::read_to_string(report)?)?;
        let link = records
            .iter()
            .find(|r| {
                r.get("stage").and_then(Json::as_str) == Some("link")
                    && json_strings(r.get("change_path"))
                        .last()
                        .is_some_and(|v| v == "client")
            })
            .ok_or("missing client link record")?;
        if number == 13 {
            assert!(link.get("first_changed_input").is_some_and(Json::is_null));
        } else {
            let cause = link
                .get("first_changed_input")
                .and_then(Json::as_str)
                .ok_or("missing generator cause")?;
            assert!(Path::new(cause).ends_with("number"));
            assert_eq!(
                json_strings(link.get("change_path")),
                [cause, "build-script-build", "probe", "client"]
            );
        }
    }
    Ok(())
}

#[test]
fn recompilation_reports_only_net_allocated_blocks() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let build = temp.base.join("objects");
    let mut previous = 0;
    for value in [13, 17] {
        fs::write(
            p.0.join("src/lib.rs"),
            format!("pub const NUMBER: i32 = {value};"),
        )?;
        let report = temp.base.join(format!("{value}.jsonl"));
        let output = fixture_command(&cli, &p.0)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &adapter)
            .env("CRABINARY_STORE_DIR", temp.base.join("store"))
            .env("CARGO_BUILD_BUILD_DIR", &build)
            .args([
                "check",
                "--locked",
                "--target-dir=target",
                "--message-format=json",
            ])
            .arg(format!("--explain-file={}", report.display()))
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut inodes = std::collections::BTreeMap::new();
        for dir in fs::read_dir(build.join("debug/deps"))? {
            for file in fs::read_dir(dir?.path())? {
                let meta = file?.metadata()?;
                inodes.insert((meta.dev(), meta.ino()), meta.blocks() * 512);
            }
        }
        let final_meta = fs::metadata(p.0.join("target/debug/libprobe.rmeta"))?;
        inodes.insert(
            (final_meta.dev(), final_meta.ino()),
            final_meta.blocks() * 512,
        );
        let current: u64 = inodes.values().sum();
        let records = parse_json_lines(&fs::read_to_string(report)?)?;
        let semantic = records
            .iter()
            .find(|r| r.get("stage").and_then(Json::as_str) == Some("semantic"))
            .ok_or("missing semantic record")?;
        assert_ne!(
            semantic.get("decision").and_then(Json::as_str),
            Some("CacheHit")
        );
        assert_eq!(
            semantic.get("additional_bytes").and_then(Json::as_u64),
            Some(current.saturating_sub(previous))
        );
        previous = current;
    }
    Ok(())
}

#[test]
fn comparison_generation_remains_pinned_during_adapter_repack() -> TestResult {
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let cli = cli_binary()?;
    let wrapper = temp.base.join("adapter");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
for prior in "$CARGO_BUILD_BUILD_DIR"/debug/deps/*.prior/interface; do
    test -f "$prior" || continue
    for lock in "$CRABINARY_STORE_DIR"/generations/*/*.lock; do
        test -f "$lock" || continue
        if flock -n -E 73 "$lock" true; then
            echo unpinned >> "$PROBE_LOG"
        elif test "$?" = 73; then
            echo pinned >> "$PROBE_LOG"
        else
            exit 1
        fi
    done
done
exec "$REAL_ADAPTER" "$@"
"#,
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700))?;
    let log = temp.base.join("lease-status");
    for value in [13, 17] {
        fs::write(
            p.0.join("src/lib.rs"),
            format!("pub fn value() -> i32 {{ {value} }}"),
        )?;
        let output = fixture_command(&cli, &p.0)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &wrapper)
            .env("REAL_ADAPTER", adapter_binary()?)
            .env("PROBE_LOG", &log)
            .env("CRABINARY_STORE_DIR", temp.base.join("store"))
            .env("CARGO_BUILD_BUILD_DIR", temp.base.join("objects"))
            .args([
                "build",
                "--locked",
                "--target-dir=target",
                "--lib",
                "--message-format=json",
            ])
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let observations = fs::read_to_string(log)?;
    assert!(observations.lines().any(|line| line == "pinned"));
    assert!(!observations.lines().any(|line| line == "unpinned"));
    Ok(())
}

#[test]
fn cancelling_a_split_root_wait_does_not_require_the_conflicting_lock_to_drain() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let store = GenerationStore::open(temp.base.join("store"))?;
    fs::write(p.0.join("src/lib.rs"), "pub fn value() {}")?;
    let request = p.request(CliCommand::Check, &["-j1"]);
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let objects = p.0.join("zz-objects");
    let mut options = inputs::Options::parse_with_env(&request, |key| {
        if key == "CARGO_BUILD_BUILD_DIR" {
            Some(objects.as_os_str().to_owned())
        } else {
            std::env::var_os(key)
        }
    })?;
    options.cancellation = Some(&cancelled);
    let policy =
        super::super::policy::AdmittedPolicy::new(&store, &request, admitted_config(&request)?)?;
    fs::create_dir_all(&objects)?;
    let blocker = fs::File::create(objects.join(".crabinary.lock"))?;
    blocker.lock()?;
    let first = p.0.join("target/.crabinary.lock");
    thread::scope(|scope| -> TestResult {
        let waiter =
            scope.spawn(|| super::super::dag::execute(&request, &options, policy, &mut Vec::new()));
        let entered = wait_until(|| first.exists());
        cancelled.store(true, Ordering::Release);
        let cancelled_before_release = wait_until(|| waiter.is_finished());
        drop(blocker);
        let result = waiter.join().map_err(|_| "output waiter panicked")?;
        assert!(entered, "the waiter did not reach the first output lock");
        assert!(
            cancelled_before_release,
            "the waiter required the second lock to drain"
        );
        assert!(matches!(result, Err(CrabinaryError::Cancelled)));
        assert!(!ticket_locked(&first)?);
        Ok(())
    })
}

struct ChildGuard {
    child: Option<std::process::Child>,
}

impl ChildGuard {
    fn spawn(mut command: std::process::Command) -> std::io::Result<Self> {
        command.process_group(0);
        Ok(Self {
            child: Some(command.spawn()?),
        })
    }

    fn child(&self) -> &std::process::Child {
        self.child.as_ref().expect("child already reaped")
    }

    fn child_mut(&mut self) -> TestResult<&mut std::process::Child> {
        self.child.as_mut().ok_or("child already reaped".into())
    }

    fn kill(&mut self) {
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
        self.child = None;
    }

    fn wait_timeout(&mut self, timeout: Duration) -> TestResult<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child_mut()?.try_wait()? {
                self.child = None;
                return Ok(status);
            }
            if Instant::now() >= deadline {
                self.kill();
                return Err(std::io::Error::other(format!("child exceeded {timeout:?}")).into());
            }
            thread::sleep(Duration::from_millis(5));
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

fn run_preflight(command: &mut std::process::Command) -> TestResult {
    let output = command.output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "preflight failed ({}): stdout: {} stderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(())
}

const BOUNDED_WAIT_FN: &str = r#"fn wait_for_path(path: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if std::path::Path::new(path).exists() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {path}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;

const BOUNDED_NESTED_FN: &str = r#"fn run_nested(args: &[&str]) {
    let mut child = std::process::Command::new(std::env::var_os("CRABINARY_BIN").unwrap())
        .args(args)
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "nested command failed: {args:?}");
            return;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("nested command timed out: {args:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;

const GATED_BUILD_SCRIPT: &str = r#"fn main() {
    if !std::path::Path::new("gate-build").exists() {
        return;
    }
    std::fs::write("nested-building", "").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if std::path::Path::new("nested-go").exists() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for nested-go"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;

static SHARED_ONE_SLOT_QUEUE: Mutex<()> = Mutex::new(());

pub(super) fn shared_queue_guard() -> MutexGuard<'static, ()> {
    SHARED_ONE_SLOT_QUEUE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn queued_for_permit(contender: &std::process::Child) -> bool {
    let fds = format!("/proc/{}/fd", contender.id());
    wait_until(|| {
        fs::read_dir(&fds).is_ok_and(|entries| {
            entries
                .flatten()
                .filter_map(|entry| fs::read_link(entry.path()).ok())
                .any(|path| {
                    path.parent() == Some(default_dir().as_path())
                        && path
                            .file_name()
                            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"wait-"))
                })
        })
    })
}

#[test]
fn queued_rebuild_cannot_replace_the_program_selected_by_run() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    let gate = temp.base.join("gate");
    let listener = std::os::unix::net::UnixListener::bind(&gate)?;
    listener.set_nonblocking(true)?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[features]\nrival=[]\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("build.rs"),
        format!(
            r"fn main() -> std::io::Result<()> {{
    let gate = std::path::Path::new({gate:?});
    if gate.exists() {{
        let mut stream = std::os::unix::net::UnixStream::connect(gate)?;
        std::io::copy(&mut stream, &mut std::io::sink())?;
    }}
    Ok(())
}}"
        ),
    )?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() {
    use std::os::unix::fs::MetadataExt;
    let program = std::env::args_os().next().unwrap();
    assert_eq!(std::path::Path::new(&program), std::env::current_dir().unwrap().join("target/debug/probe"));
    let replaced = std::fs::metadata("/proc/self/exe").unwrap().ino()
        != std::fs::metadata(program).unwrap().ino();
    println!("rival={} replaced={replaced}", cfg!(feature="rival"));
}"#,
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let launch = |args: &[&str]| {
        fixture_command(&cli, &p.0)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &adapter)
            .env("CRABINARY_STORE_DIR", temp.base.join("store"))
            .args(args)
            .args(["--locked", "--target-dir=target", "-j1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
    };
    let run = launch(&["run"])?;
    let mut connection = None;
    assert!(wait_until(|| {
        connection = listener.accept().ok();
        connection.is_some()
    }));
    fs::remove_file(gate)?;
    let rebuild = launch(&["build", "--features=rival", "--message-format=json"])?;
    let queued = queued_for_permit(&rebuild);
    drop(connection);
    let built = rebuild.wait_with_output()?;
    let selected = run.wait_with_output()?;
    assert!(queued, "queued rebuild never waited for a permit");
    assert!(
        built.status.success(),
        "queued rebuild failed with {}: {}",
        built.status,
        String::from_utf8_lossy(&built.stderr)
    );
    assert!(
        selected.status.success(),
        "selected run failed with {}: {}",
        selected.status,
        String::from_utf8_lossy(&selected.stderr)
    );
    assert_eq!(selected.stdout, b"rival=false replaced=true\n");
    let rival = std::process::Command::new(p.0.join("target/debug/probe"))
        .current_dir(&p.0)
        .output()?;
    assert!(rival.status.success());
    assert_eq!(rival.stdout, b"rival=true replaced=false\n");
    Ok(())
}

struct NestedQueueCase {
    nested_args: &'static [&'static str],
    preflight_json: bool,
    contender_spoof_observe: bool,
}

struct NestedQueueStartup {
    runner: ChildGuard,
    contender: Option<ChildGuard>,
    running: bool,
    queued: bool,
    locked: Option<TestResult<bool>>,
}

struct NestedQueueRelease {
    released: Option<std::io::Result<()>>,
    building: bool,
    still_queued: bool,
    go: Option<std::io::Result<()>>,
}

fn write_nested_queue_project(project: &Path, nested_args: &[&str]) -> TestResult<()> {
    fs::write(project.join("build.rs"), "fn main() {}")?;
    fs::write(project.join("src/lib.rs"), "pub fn library() {}")?;
    let nested_args = format!("&{nested_args:?}");
    fs::write(
        project.join("src/main.rs"),
        format!(
            r#"{BOUNDED_WAIT_FN}{BOUNDED_NESTED_FN}fn main() {{
    std::fs::write("running", "").unwrap();
    wait_for_path("continue");
    std::fs::write("gate-build", "").unwrap();
    std::fs::write("build.rs", {GATED_BUILD_SCRIPT:?}).unwrap();
    run_nested({nested_args});
    std::fs::write("nested", "").unwrap();
}}"#,
        ),
    )?;
    Ok(())
}

fn nested_queue_command(
    program: &Path,
    project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
) -> std::process::Command {
    let mut command = fixture_command(program, project);
    command
        .env("CRABINARY_BIN", cli)
        .env("CRABINARY_ADAPTER_BIN", adapter)
        .env("CRABINARY_STORE_DIR", temp.base.join("store"));
    command
}

fn run_nested_queue_preflight(
    project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
    json: bool,
) -> TestResult<()> {
    let mut preflight =
        nested_queue_command(Path::new("/usr/bin/timeout"), project, temp, cli, adapter);
    preflight.args(["--kill-after=2s", "20s"]).arg(cli).args([
        "build",
        "--locked",
        "--target-dir=target",
        "-j1",
    ]);
    if json {
        preflight.arg("--message-format=json");
    }
    run_preflight(&mut preflight)
}

fn spawn_nested_queue_runner(
    project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
) -> std::io::Result<ChildGuard> {
    let mut command =
        nested_queue_command(Path::new("/usr/bin/timeout"), project, temp, cli, adapter);
    command.args(["--kill-after=2s", "20s"]).arg(cli).args([
        "run",
        "--locked",
        "--target-dir=target",
        "-j1",
    ]);
    ChildGuard::spawn(command)
}

fn spawn_nested_queue_contender(
    project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
    spoof_observe: bool,
) -> std::io::Result<ChildGuard> {
    let mut command = nested_queue_command(cli, project, temp, cli, adapter);
    if spoof_observe {
        command.env(
            "CRABINARY_OBSERVE_FILE",
            temp.base.join("spoof-observe.jsonl"),
        );
    }
    command.args([
        "build",
        "--lib",
        "--locked",
        "--target-dir=target",
        "-j1",
        "--message-format=json",
    ]);
    ChildGuard::spawn(command)
}

fn start_nested_queue(
    project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
    spoof_observe: bool,
) -> TestResult<NestedQueueStartup> {
    let runner = spawn_nested_queue_runner(project, temp, cli, adapter)?;
    let running = wait_until(|| project.join("running").exists());
    if !running {
        return Ok(NestedQueueStartup {
            runner,
            contender: None,
            running,
            queued: false,
            locked: None,
        });
    }
    let contender = spawn_nested_queue_contender(project, temp, cli, adapter, spoof_observe)?;
    let queued = queued_for_permit(contender.child());
    let locked = Some(ticket_locked(&project.join("target/.crabinary.lock")));
    Ok(NestedQueueStartup {
        runner,
        contender: Some(contender),
        running,
        queued,
        locked,
    })
}

fn release_nested_queue(project: &Path, startup: &NestedQueueStartup) -> NestedQueueRelease {
    let startup_ok = startup.running && startup.queued && matches!(startup.locked, Some(Ok(false)));
    if !startup_ok {
        return NestedQueueRelease {
            released: None,
            building: false,
            still_queued: false,
            go: None,
        };
    }
    let released = Some(fs::write(project.join("continue"), ""));
    let building = wait_for_nested_building(project);
    let still_queued = building
        && startup
            .contender
            .as_ref()
            .is_some_and(|contender| queued_for_permit(contender.child()));
    let go = if still_queued {
        Some(fs::write(project.join("nested-go"), ""))
    } else {
        None
    };
    NestedQueueRelease {
        released,
        building,
        still_queued,
        go,
    }
}

fn reap_nested_queue(
    project: &Path,
    startup: &mut NestedQueueStartup,
) -> (
    TestResult<std::process::ExitStatus>,
    TestResult<std::process::ExitStatus>,
) {
    let _ = fs::write(project.join("continue"), "");
    let _ = fs::write(project.join("nested-go"), "");
    let ran = startup.runner.wait_timeout(Duration::from_secs(20));
    let built = match startup.contender.as_mut() {
        Some(contender) => contender.wait_timeout(Duration::from_secs(20)),
        None => Err(std::io::Error::other(
            "contender was not started because the outer program never reached `running`",
        )
        .into()),
    };
    (ran, built)
}

fn nested_single_slot_queue_case(case: &NestedQueueCase) -> TestResult<()> {
    let _shared_queue = shared_queue_guard();
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    write_nested_queue_project(&p.0, case.nested_args)?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    run_nested_queue_preflight(&p.0, &temp, &cli, &adapter, case.preflight_json)?;
    let mut startup =
        start_nested_queue(&p.0, &temp, &cli, &adapter, case.contender_spoof_observe)?;
    let release = release_nested_queue(&p.0, &startup);
    let (ran, built) = reap_nested_queue(&p.0, &mut startup);
    let running = startup.running;
    let queued = startup.queued;
    let locked = &startup.locked;
    let released = &release.released;
    let building = release.building;
    let still_queued = release.still_queued;
    let go = &release.go;
    assert!(
        running,
        "outer program never wrote the `running` entry marker; \
         runner outcome: {ran:?}; contender outcome: {built:?}"
    );
    assert!(
        queued,
        "contender never queued for a permit; locked: {locked:?}; \
         runner outcome: {ran:?}; contender outcome: {built:?}"
    );
    assert!(
        matches!(locked, Some(Ok(false))),
        "the completed build root lock was held or could not be probed; \
         locked: {locked:?}"
    );
    assert!(
        matches!(released, Some(Ok(()))),
        "could not write `continue` to release the outer program: {released:?}"
    );
    assert!(
        building,
        "nested command never wrote the `nested-building` entry marker; \
         runner outcome: {ran:?}; contender outcome: {built:?}"
    );
    assert!(
        still_queued,
        "contender was not queued while the nested command ran its gated \
         build script; building: {building}; locked: {locked:?}"
    );
    assert!(
        matches!(go, Some(Ok(()))),
        "could not write `nested-go` to release the gated build script: {go:?}"
    );
    assert!(
        matches!(ran, Ok(status) if status.success()),
        "outer `run` command failed: {ran:?}"
    );
    assert!(
        matches!(built, Ok(status) if status.success()),
        "contender `build` command failed: {built:?}"
    );
    assert!(
        p.0.join("nested").exists(),
        "nested command never wrote the `nested` completion marker"
    );
    Ok(())
}

#[test]
fn an_ordinary_waiter_cannot_lock_out_a_nested_single_slot_check() -> TestResult {
    nested_single_slot_queue_case(&NestedQueueCase {
        nested_args: &["check", "--lib", "--locked", "--target-dir=target", "-j1"],
        preflight_json: false,
        contender_spoof_observe: false,
    })
}

#[test]
fn single_slot_run_can_build_its_own_workspace() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn stale() {}")?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() {
    std::fs::write("src/lib.rs", "pub fn freshly_built() {}\n").unwrap();
    let status = std::process::Command::new(std::env::var_os("CRABINARY_BIN").unwrap())
        .args([
            "build",
            "--lib",
            "--message-format=json",
            "--locked",
            "--target-dir=target",
            "-j1",
        ])
        .status()
        .unwrap();
    assert!(status.success());
}"#,
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let status = fixture_command(Path::new("/usr/bin/timeout"), &p.0)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", temp.base.join("store"))
        .args(["--kill-after=2s", "20s"])
        .arg(&cli)
        .args(["run", "--locked", "--target-dir=target", "-j1"])
        .status()?;
    assert!(status.success());
    assert!(fs::metadata(p.0.join("target/debug/libprobe.rlib"))?.len() > 0);
    Ok(())
}

fn wait_for_nested_building(dir: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if dir.join("nested-building").exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    dir.join("nested-building").exists()
}

#[test]
fn single_slot_test_harness_can_test_no_run_its_own_workspace() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    fs::write(p.0.join("build.rs"), "fn main() {}")?;
    fs::write(
        p.0.join("src/lib.rs"),
        format!(
            r#"{BOUNDED_NESTED_FN}#[test]
fn nested_test_no_run() {{
    std::fs::write("gate-build", "").unwrap();
    std::fs::write("build.rs", {GATED_BUILD_SCRIPT:?}).unwrap();
    run_nested(&["test", "--lib", "--no-run", "--locked", "--target-dir=target", "-j1"]);
    std::fs::write("nested", "").unwrap();
}}"#,
        ),
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let configure = |command: &mut std::process::Command| {
        command
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &adapter)
            .env("CRABINARY_STORE_DIR", temp.base.join("store"));
    };
    let mut preflight = fixture_command(Path::new("/usr/bin/timeout"), &p.0);
    configure(&mut preflight);
    preflight.args(["--kill-after=2s", "20s"]).arg(&cli).args([
        "test",
        "--lib",
        "--no-run",
        "--locked",
        "--target-dir=target",
        "-j1",
    ]);
    run_preflight(&mut preflight)?;
    let mut outer_command = fixture_command(Path::new("/usr/bin/timeout"), &p.0);
    configure(&mut outer_command);
    outer_command
        .args(["--kill-after=2s", "20s"])
        .arg(&cli)
        .args(["test", "--lib", "--locked", "--target-dir=target", "-j1"]);
    let mut outer = ChildGuard::spawn(outer_command)?;
    let building = wait_for_nested_building(&p.0);
    let no_free_slot =
        (|| -> TestResult<bool> { Ok(PermitPool::unregistered()?.try_acquire()?.is_none()) })();
    let gated = building && matches!(no_free_slot, Ok(true));
    let mut released = None;
    if gated {
        released = Some(fs::write(p.0.join("nested-go"), ""));
    } else {
        let _ = fs::write(p.0.join("nested-go"), "");
    }
    let outcome = outer.wait_timeout(Duration::from_secs(20));
    assert!(
        building,
        "nested test build never wrote the `nested-building` entry marker; \
         outer outcome: {outcome:?}"
    );
    assert!(
        matches!(no_free_slot, Ok(true)),
        "a permit was free, or the pool could not be probed, while the nested \
         test build was gated; no_free_slot: {no_free_slot:?}"
    );
    assert!(
        matches!(released, Some(Ok(()))),
        "could not write `nested-go` to release the gated build script: {released:?}"
    );
    assert!(
        matches!(outcome, Ok(status) if status.success()),
        "outer `test` command failed: {outcome:?}"
    );
    assert!(
        p.0.join("nested").exists(),
        "nested test command never wrote the `nested` completion marker"
    );
    Ok(())
}

const EXEC_WITNESS_BUILD_SCRIPT: &str = r#"fn main() {
    use std::os::unix::fs::MetadataExt;
    if !std::path::Path::new("exec-armed").exists() {
        return;
    }
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let ppid = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .unwrap()
        .trim();
    let cmdline = std::fs::read(format!("/proc/{ppid}/cmdline")).unwrap();
    let mut args: Vec<&[u8]> = cmdline.split(|byte| *byte == 0).collect();
    if matches!(args.last(), Some(last) if last.is_empty()) {
        args.pop();
    }
    let observed_pid: String =
        if args.get(1).map(|arg| *arg) == Some(&b"--build-script-supervisor"[..]) {
            assert_eq!(args.len(), 4);
            let recorded_parent = std::str::from_utf8(args[2]).unwrap();
            let supervisor_status =
                std::fs::read_to_string(format!("/proc/{ppid}/status")).unwrap();
            let supervisor_ppid = supervisor_status
                .lines()
                .find_map(|line| line.strip_prefix("PPid:"))
                .unwrap()
                .trim();
            assert_eq!(recorded_parent, supervisor_ppid);
            let supervisor_metadata =
                std::fs::metadata(format!("/proc/{ppid}/exe")).unwrap();
            let supervisor_parent_metadata =
                std::fs::metadata(format!("/proc/{supervisor_ppid}/exe")).unwrap();
            assert_eq!(
                (supervisor_metadata.dev(), supervisor_metadata.ino()),
                (
                    supervisor_parent_metadata.dev(),
                    supervisor_parent_metadata.ino()
                )
            );
            supervisor_ppid.to_owned()
        } else {
            ppid.to_owned()
        };
    std::fs::write("nested-parent-pid", &observed_pid).unwrap();
    std::fs::write("nested-building", "").unwrap();
    let cli_status =
        std::fs::read_to_string(format!("/proc/{observed_pid}/status")).unwrap();
    let cli_ppid = cli_status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .unwrap()
        .trim();
    std::fs::write("nested-cli-ppid", cli_ppid).unwrap();
    let cli_exe = format!("/proc/{observed_pid}/exe");
    let cli_metadata = std::fs::metadata(&cli_exe).unwrap();
    std::fs::write(
        "nested-exe-id",
        format!("{}:{}", cli_metadata.dev(), cli_metadata.ino()),
    )
    .unwrap();
    std::fs::write(
        "nested-exe-path",
        std::fs::read_link(&cli_exe).unwrap().display().to_string(),
    )
    .unwrap();
}
"#;

const EXEC_NO_RUN_WITNESS: &str = "exec_replacement_no_run_witness";
const EXEC_NO_RUN_BODY_MARKER: &str = "exec-no-run-body-ran";

fn nested_no_run_harness(project: &Path) -> TestResult<PathBuf> {
    let deps = project.join("target/debug/deps");
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(&deps)? {
        let entry = entry?;
        let unit = entry.path();
        if !unit.is_dir()
            || !unit
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().ends_with(b"-native"))
        {
            continue;
        }
        let harness = unit.join("probe-crabinary-executable");
        let Ok(metadata) = fs::metadata(&harness) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
        if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            newest = Some((modified, harness));
        }
    }
    match newest {
        Some((_, harness)) => Ok(harness),
        None => Err(std::io::Error::other(format!(
            "nested `test --no-run` left no probe-crabinary-executable under {}",
            deps.display()
        ))
        .into()),
    }
}

fn assert_exec_replacement_witnesses(project: &Path, cli: &Path) -> TestResult<()> {
    let replacement_pid = fs::read_to_string(project.join("exec-pid"))?;
    let nested_parent_pid = fs::read_to_string(project.join("nested-parent-pid"))?;
    assert_eq!(
        nested_parent_pid.trim(),
        replacement_pid.trim(),
        "the nested `test --no-run` process was not the exec replacement \
         retaining the runner pid"
    );
    let parent_at_exec_time = fs::read_to_string(project.join("exec-ppid"))?;
    let nested_cli_ppid = fs::read_to_string(project.join("nested-cli-ppid"))?;
    assert_eq!(
        nested_cli_ppid.trim(),
        parent_at_exec_time.trim(),
        "the nested `test --no-run` cli process was not parented by the \
         same process that parented the exec replacement"
    );
    let exec_exe_id = fs::read_to_string(project.join("exec-exe-id"))?;
    let nested_exe_id = fs::read_to_string(project.join("nested-exe-id"))?;
    assert_ne!(
        nested_exe_id.trim(),
        exec_exe_id.trim(),
        "the nested `test --no-run` process retained the runner program's exe"
    );
    let nested_exe_path = fs::read_to_string(project.join("nested-exe-path"))?;
    assert_eq!(
        Path::new(nested_exe_path.trim()).file_name(),
        cli.file_name(),
        "the nested `test --no-run` process was not the cli program"
    );
    assert!(
        project.join("nested-building").exists(),
        "nested `test --no-run` never ran its build script"
    );
    let harness = nested_no_run_harness(project)?;
    assert!(
        !project.join(EXEC_NO_RUN_BODY_MARKER).exists(),
        "nested `test --no-run` ran the witness test body"
    );
    let listing = fixture_command(Path::new("/usr/bin/timeout"), project)
        .args(["--kill-after=2s", "10s"])
        .arg(&harness)
        .arg("--list")
        .output()?;
    let stdout = String::from_utf8_lossy(&listing.stdout);
    assert!(
        listing.status.success(),
        "nested test harness --list failed ({}): stdout: {stdout} stderr: {}",
        listing.status,
        String::from_utf8_lossy(&listing.stderr)
    );
    let listed = format!("{EXEC_NO_RUN_WITNESS}: test");
    assert!(
        stdout.lines().any(|line| line == listed.as_str()),
        "nested test harness --list did not list {listed}: {stdout}"
    );
    assert!(
        !project.join(EXEC_NO_RUN_BODY_MARKER).exists(),
        "listing the nested test harness ran the witness test body"
    );
    assert!(
        matches!(
            ticket_locked(&project.join("target/.crabinary.lock")),
            Ok(false)
        ),
        "the build output lock was still held after the exec replacement exited"
    );
    Ok(())
}

#[test]
fn single_slot_run_exec_replacing_program_can_test_no_run_its_own_workspace() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let p = Project::new()?;
    let temp = PermitDir::new()?;
    fs::write(
        p.0.join("src/lib.rs"),
        format!(
            "pub fn library() {{}}\n#[test]\nfn {EXEC_NO_RUN_WITNESS}() {{\n    std::fs::write({EXEC_NO_RUN_BODY_MARKER:?}, \"\").unwrap();\n}}\n"
        ),
    )?;
    fs::write(p.0.join("build.rs"), "fn main() {}")?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    fs::write(
        p.0.join("src/main.rs"),
        format!(
            r#"use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
fn main() {{
    std::fs::write("exec-pid", std::process::id().to_string()).unwrap();
    let exe_metadata = std::fs::metadata("/proc/self/exe").unwrap();
    std::fs::write(
        "exec-exe-id",
        format!("{{}}:{{}}", exe_metadata.dev(), exe_metadata.ino()),
    )
    .unwrap();
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let ppid = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .unwrap()
        .trim();
    std::fs::write("exec-ppid", ppid).unwrap();
    std::fs::write("build.rs", {EXEC_WITNESS_BUILD_SCRIPT:?}).unwrap();
    std::fs::write("exec-armed", "").unwrap();
    let mut command = std::process::Command::new({cli:?});
    command
        .env_remove("CRABINARY_OBSERVE_FILE")
        .args([
            "test",
            "--lib",
            "--no-run",
            "--locked",
            "--target-dir=target",
            "-j1",
        ]);
    let error = command.exec();
    panic!("exec returned: {{error}}");
}}"#
        ),
    )?;
    let mut preflight =
        nested_queue_command(Path::new("/usr/bin/timeout"), &p.0, &temp, &cli, &adapter);
    preflight.args(["--kill-after=2s", "20s"]).arg(&cli).args([
        "test",
        "--lib",
        "--no-run",
        "--locked",
        "--target-dir=target",
        "-j1",
    ]);
    run_preflight(&mut preflight)?;
    let mut outer_command = nested_queue_command(&cli, &p.0, &temp, &cli, &adapter);
    outer_command.env_remove("CRABINARY_OBSERVE_FILE").args([
        "run",
        "--locked",
        "--target-dir=target",
        "-j1",
    ]);
    let mut outer = ChildGuard::spawn(outer_command)?;
    let outcome = outer.wait_timeout(Duration::from_secs(20));
    drop(outer);
    assert!(
        matches!(outcome, Ok(status) if status.success()),
        "outer `run` whose program execs nested `test --no-run` failed: {outcome:?}"
    );
    assert_exec_replacement_witnesses(&p.0, &cli)?;
    Ok(())
}

fn wait_for_marker(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    path.exists()
}

const INDEPENDENT_NESTED_BUILD_SCRIPT: &str = r#"fn main() {
    std::fs::write("buildrs-entered", std::process::id().to_string()).unwrap();
    let gate_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if std::path::Path::new("release-buildrs").exists() {
            break;
        }
        assert!(
            std::time::Instant::now() < gate_deadline,
            "timed out waiting for release-buildrs"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut child = std::process::Command::new(__CLI__)
        .current_dir(__NESTED_WORKSPACE__)
        .env("CRABINARY_BIN", __CLI__)
        .env("CRABINARY_ADAPTER_BIN", __ADAPTER__)
        .env("CRABINARY_STORE_DIR", __STORE__)
        .env_remove("CRABINARY_OBSERVE_FILE")
        .args([
            "build",
            "--lib",
            "--locked",
            "--target-dir=target",
            "-j1",
            "--message-format=json",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "nested build failed: {status}");
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("nested build timed out");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::fs::write("nested-done", "").unwrap();
}
"#;

fn write_independent_nested_build_script(
    project: &Path,
    nested: &Path,
    cli: &Path,
    adapter: &Path,
    store: &Path,
) -> TestResult<()> {
    let script = INDEPENDENT_NESTED_BUILD_SCRIPT
        .replace("__CLI__", &format!("{cli:?}"))
        .replace("__ADAPTER__", &format!("{adapter:?}"))
        .replace("__STORE__", &format!("{store:?}"))
        .replace("__NESTED_WORKSPACE__", &format!("{nested:?}"));
    fs::write(project.join("build.rs"), script)?;
    Ok(())
}

fn run_independent_workspace_preflight(
    nested_project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
    nested_store: &Path,
) -> TestResult<()> {
    let mut preflight = nested_queue_command(
        Path::new("/usr/bin/timeout"),
        nested_project,
        temp,
        cli,
        adapter,
    );
    preflight
        .env("CRABINARY_STORE_DIR", nested_store)
        .args(["--kill-after=2s", "20s"])
        .arg(cli)
        .args([
            "build",
            "--lib",
            "--target-dir=target",
            "-j1",
            "--message-format=json",
        ]);
    run_preflight(&mut preflight)
}

fn assert_independent_nested_outputs(
    outer_project: &Path,
    nested_project: &Path,
) -> TestResult<()> {
    assert!(
        outer_project.join("nested-done").exists(),
        "nested build never completed inside the outer build script"
    );
    assert!(
        fs::metadata(nested_project.join("target/debug/libprobe.rlib"))?.len() > 0,
        "nested build did not materialize its library in its own workspace target"
    );
    assert!(fs::metadata(outer_project.join("target/debug/libprobe.rlib"))?.len() > 0);
    assert!(
        matches!(
            ticket_locked(&outer_project.join("target/.crabinary.lock")),
            Ok(false)
        ),
        "the outer build output lock was still held after completion"
    );
    assert!(
        matches!(
            ticket_locked(&nested_project.join("target/.crabinary.lock")),
            Ok(false)
        ),
        "the nested build output lock was still held after completion"
    );
    Ok(())
}

#[test]
fn single_slot_build_script_can_build_an_independent_workspace() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let outer_project = Project::new()?;
    let nested_project = Project::new()?;
    let temp = PermitDir::new()?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let nested_store = temp.base.join("nested-store");
    fs::write(
        nested_project.0.join("src/lib.rs"),
        "pub fn nested_library() {}",
    )?;
    fs::write(nested_project.0.join("build.rs"), "fn main() {}")?;
    fs::write(
        outer_project.0.join("src/lib.rs"),
        "pub fn outer_library() {}",
    )?;
    write_independent_nested_build_script(
        &outer_project.0,
        &nested_project.0,
        &cli,
        &adapter,
        &nested_store,
    )?;
    run_independent_workspace_preflight(&nested_project.0, &temp, &cli, &adapter, &nested_store)?;
    fs::remove_file(nested_project.0.join("target/debug/libprobe.rlib"))?;
    let mut outer_command = nested_queue_command(&cli, &outer_project.0, &temp, &cli, &adapter);
    outer_command.env_remove("CRABINARY_OBSERVE_FILE").args([
        "build",
        "--lib",
        "--locked",
        "--target-dir=target",
        "-j1",
        "--message-format=json",
    ]);
    let mut outer = ChildGuard::spawn(outer_command)?;
    let entered = wait_for_marker(
        &outer_project.0.join("buildrs-entered"),
        Duration::from_secs(15),
    );
    let no_free_slot =
        (|| -> TestResult<bool> { Ok(PermitPool::unregistered()?.try_acquire()?.is_none()) })();
    let released = fs::write(outer_project.0.join("release-buildrs"), "");
    let outcome = outer.wait_timeout(Duration::from_secs(20));
    drop(outer);
    assert!(
        entered,
        "outer build script never wrote the `buildrs-entered` marker; \
         outcome: {outcome:?}"
    );
    assert!(
        matches!(no_free_slot, Ok(true)),
        "a permit was free, or the pool could not be probed, while the outer \
         build script was gated in the sole slot; no_free_slot: {no_free_slot:?}"
    );
    assert!(
        matches!(released, Ok(())),
        "could not write `release-buildrs` to release the outer build script: \
         {released:?}"
    );
    assert!(
        matches!(outcome, Ok(status) if status.success()),
        "outer `build` whose build script runs a nested `build` failed: {outcome:?}"
    );
    assert_independent_nested_outputs(&outer_project.0, &nested_project.0)?;
    Ok(())
}

const ASYNC_LOAN_CHILD_BUILD_SCRIPT: &str = r#"fn main() {
    std::fs::write("buildrs-entered", std::process::id().to_string()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if std::path::Path::new("release-buildrs").exists() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for release-buildrs"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;

const ASYNC_LOAN_OUTER_BUILD_SCRIPT: &str = r#"fn main() {
    let mut child = std::process::Command::new(__CLI__)
        .current_dir(__NESTED_WORKSPACE__)
        .env("CRABINARY_BIN", __CLI__)
        .env("CRABINARY_ADAPTER_BIN", __ADAPTER__)
        .env("CRABINARY_STORE_DIR", __STORE__)
        .env_remove("CRABINARY_OBSERVE_FILE")
        .args([
            "build",
            "--lib",
            "--locked",
            "--target-dir=target",
            "-j1",
            "--message-format=json",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::fs::write("async-nested-pid", child.id().to_string()).unwrap();
    let gate = std::path::Path::new(__NESTED_GATE__);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if gate.exists() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for nested gate"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;

fn write_async_loan_outer_script(
    project: &Path,
    nested: &Path,
    cli: &Path,
    adapter: &Path,
    store: &Path,
) -> TestResult<()> {
    let script = ASYNC_LOAN_OUTER_BUILD_SCRIPT
        .replace("__CLI__", &format!("{cli:?}"))
        .replace("__ADAPTER__", &format!("{adapter:?}"))
        .replace("__STORE__", &format!("{store:?}"))
        .replace("__NESTED_WORKSPACE__", &format!("{nested:?}"))
        .replace(
            "__NESTED_GATE__",
            &format!("{:?}", nested.join("buildrs-entered")),
        );
    fs::write(project.join("build.rs"), script)?;
    Ok(())
}

fn write_async_loan_projects(
    outer: &Path,
    nested: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
) -> TestResult<()> {
    let nested_store = temp.base.join("nested-store");
    fs::write(nested.join("src/lib.rs"), "pub fn nested_library() {}\n")?;
    fs::write(outer.join("src/lib.rs"), "pub fn outer_library() {}\n")?;
    fs::write(nested.join("build.rs"), "fn main() {}\n")?;
    run_independent_workspace_preflight(nested, temp, cli, adapter, &nested_store)?;
    fs::remove_file(nested.join("target/debug/libprobe.rlib"))?;
    fs::write(nested.join("build.rs"), ASYNC_LOAN_CHILD_BUILD_SCRIPT)?;
    write_async_loan_outer_script(outer, nested, cli, adapter, &nested_store)
}

const BORROWER_STARTER_SCRIPT: &str = r#"import ctypes
import os
import subprocess
import sys

STARTER_MARKER = "crabinary-subreaper-starter-v1"
libc = ctypes.CDLL("libc.so.6", use_errno=True)
libc.prctl.restype = ctypes.c_int
libc.prctl.argtypes = [ctypes.c_int] + [ctypes.c_ulong] * 4
if libc.prctl(36, 1, 0, 0, 0) != 0:
    raise OSError(ctypes.get_errno(), "prctl(PR_SET_CHILD_SUBREAPER) failed")
cli, adapter, store, nested, outer = sys.argv[1:6]
env = dict(os.environ)
env.pop("CRABINARY_OBSERVE_FILE", None)
env["CRABINARY_BIN"] = cli
env["CRABINARY_ADAPTER_BIN"] = adapter
env["CRABINARY_STORE_DIR"] = store
borrower = subprocess.Popen(
    [
        cli,
        "build",
        "--lib",
        "--locked",
        "--target-dir=target",
        "-j1",
        "--message-format=json",
    ],
    cwd=nested,
    env=env,
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
with open(os.path.join(outer, "async-nested-pid"), "w") as pid_file:
    pid_file.write(str(borrower.pid))
while True:
    try:
        pid, status = os.waitpid(-1, 0)
    except ChildProcessError:
        break
    except InterruptedError:
        continue
    if pid == borrower.pid:
        borrower.returncode = os.waitstatus_to_exitcode(status)
"#;

const SUPERVISED_LOAN_OUTER_BUILD_SCRIPT: &str = r#"fn main() {
    let mut child = std::process::Command::new(__PYTHON__)
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg(__STARTER__)
        .arg(__CLI__)
        .arg(__ADAPTER__)
        .arg(__STORE__)
        .arg(__NESTED_WORKSPACE__)
        .arg(__OUTER_WORKSPACE__)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::fs::write("async-starter-pid", child.id().to_string()).unwrap();
    let gate = std::path::Path::new(__NESTED_GATE__);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if gate.exists() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for nested gate"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;

fn write_supervised_loan_projects(
    outer: &Path,
    nested: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
) -> TestResult<()> {
    write_async_loan_projects(outer, nested, temp, cli, adapter)?;
    let python = python3_executable()?;
    let script = SUPERVISED_LOAN_OUTER_BUILD_SCRIPT
        .replace("__PYTHON__", &format!("{python:?}"))
        .replace("__STARTER__", &format!("{BORROWER_STARTER_SCRIPT:?}"))
        .replace("__CLI__", &format!("{cli:?}"))
        .replace("__ADAPTER__", &format!("{adapter:?}"))
        .replace(
            "__STORE__",
            &format!("{:?}", temp.base.join("nested-store")),
        )
        .replace("__NESTED_WORKSPACE__", &format!("{nested:?}"))
        .replace("__OUTER_WORKSPACE__", &format!("{outer:?}"))
        .replace(
            "__NESTED_GATE__",
            &format!("{:?}", nested.join("buildrs-entered")),
        );
    fs::write(outer.join("build.rs"), script)?;
    Ok(())
}

fn read_async_nested_pid(project: &Path) -> Option<u32> {
    fs::read_to_string(project.join("async-nested-pid"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn borrower_borrow_ticket(pid: u32) -> Option<PathBuf> {
    let entries = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    entries.flatten().find_map(|entry| {
        let path = fs::read_link(entry.path()).ok()?;
        let name = path.file_name()?;
        if path.parent() != Some(default_dir().as_path())
            || !name.as_encoded_bytes().starts_with(b"borrow-")
        {
            return None;
        }
        matches!(ticket_locked(&path), Ok(true)).then_some(path)
    })
}

fn wait_for_borrow_ticket(pid: u32) -> Option<PathBuf> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(ticket) = borrower_borrow_ticket(pid) {
            return Some(ticket);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn process_exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

fn spawn_async_loan_build(
    project: &Path,
    temp: &PermitDir,
    cli: &Path,
    adapter: &Path,
    store: &Path,
) -> std::io::Result<ChildGuard> {
    let mut command = nested_queue_command(cli, project, temp, cli, adapter);
    command
        .env_remove("CRABINARY_OBSERVE_FILE")
        .env("CRABINARY_STORE_DIR", store)
        .args([
            "build",
            "--lib",
            "--locked",
            "--target-dir=target",
            "-j1",
            "--message-format=json",
        ]);
    ChildGuard::spawn(command)
}

fn library_built(project: &Path) -> bool {
    fs::metadata(project.join("target/debug/libprobe.rlib")).is_ok_and(|meta| meta.len() > 0)
}

fn borrow_waiter_present(inode: u64) -> bool {
    let Ok(locks) = fs::read_to_string("/proc/locks") else {
        return false;
    };
    locks.lines().any(|line| {
        let mut fields = line.split_whitespace();
        if fields.nth(1) != Some("->") || fields.next() != Some("FLOCK") {
            return false;
        }
        let Some(field) = fields.nth(3) else {
            return false;
        };
        fields.count() == 2
            && field.rsplit_once(':').is_some_and(|(prefix, value)| {
                prefix
                    .rsplit_once(':')
                    .is_some_and(|(head, _)| !head.contains(':'))
                    && value.parse::<u64>() == Ok(inode)
            })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OuterHandback {
    WaitingOnBorrow,
    FinishedWhileBorrowLive,
    BuiltWhileBorrowLive,
    TimedOut,
}

fn observe_outer_handback(
    outer: &mut ChildGuard,
    outer_project: &Path,
    borrow_ticket: &Path,
    timeout: Duration,
) -> OuterHandback {
    let inode = fs::metadata(borrow_ticket).map_or(0, |meta| meta.ino());
    let deadline = Instant::now() + timeout;
    loop {
        let finished = match outer.child_mut() {
            Ok(child) => matches!(child.try_wait(), Ok(Some(_))),
            Err(_) => true,
        };
        if finished {
            return OuterHandback::FinishedWhileBorrowLive;
        }
        if library_built(outer_project) {
            return OuterHandback::BuiltWhileBorrowLive;
        }
        if inode != 0 && borrow_waiter_present(inode) {
            return OuterHandback::WaitingOnBorrow;
        }
        if Instant::now() >= deadline {
            return OuterHandback::TimedOut;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn live_generator_loan_blocks_sibling_until_borrower_departs() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let outer_project = Project::new()?;
    let nested_project = Project::new()?;
    let temp = PermitDir::new()?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    write_async_loan_projects(&outer_project.0, &nested_project.0, &temp, &cli, &adapter)?;
    let outer_store = temp.base.join("store");
    let mut outer = spawn_async_loan_build(&outer_project.0, &temp, &cli, &adapter, &outer_store)?;
    let entered = wait_for_marker(
        &nested_project.0.join("buildrs-entered"),
        Duration::from_secs(15),
    );
    let pid_seen = wait_until(|| read_async_nested_pid(&outer_project.0).is_some());
    let nested_pid = read_async_nested_pid(&outer_project.0);
    let borrow_ticket = nested_pid.and_then(wait_for_borrow_ticket);
    let handback = match borrow_ticket.as_deref() {
        Some(ticket) if entered => observe_outer_handback(
            &mut outer,
            &outer_project.0,
            ticket,
            Duration::from_secs(20),
        ),
        _ => OuterHandback::TimedOut,
    };
    let borrow_locked_while_gated = borrow_ticket
        .as_deref()
        .is_some_and(|ticket| matches!(ticket_locked(ticket), Ok(true)));
    let built_while_gated = library_built(&outer_project.0);
    let released = fs::write(nested_project.0.join("release-buildrs"), "");
    let outer_outcome = outer.wait_timeout(Duration::from_secs(20));
    let borrower_gone = nested_pid.is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let nested_built = library_built(&nested_project.0);
    let outer_built = library_built(&outer_project.0);
    assert!(entered, "child generator never entered its gate");
    assert!(
        pid_seen && nested_pid.is_some(),
        "outer generator never recorded the nested borrower pid"
    );
    assert!(
        borrow_ticket.is_some(),
        "borrower held no locked borrow ticket in the default permit dir"
    );
    assert!(
        borrow_locked_while_gated,
        "borrow ticket was not locked while the child generator was gated"
    );
    assert!(
        matches!(handback, OuterHandback::WaitingOnBorrow),
        "outer build did not wait on the live borrow ticket before its next work: {handback:?}"
    );
    assert!(
        !built_while_gated,
        "outer build compiled its next work while the borrow ticket remained"
    );
    assert!(
        matches!(released, Ok(())),
        "could not write `release-buildrs`: {released:?}"
    );
    assert!(
        matches!(outer_outcome, Ok(status) if status.success()),
        "outer build failed after borrower release: {outer_outcome:?}"
    );
    assert!(
        borrower_gone,
        "borrower process remained after gate release"
    );
    assert!(
        nested_built,
        "nested build did not materialize its library after gate release"
    );
    assert!(
        outer_built,
        "outer build did not materialize its library after borrower release"
    );
    Ok(())
}

fn wait_until_timeout(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    condition()
}

fn content_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn nested_supervisor_pid(generator_pid: u32, borrower_pid: u32) -> Option<u32> {
    let (supervisor, generator_group) = proc_parent_and_group(generator_pid)?;
    if generator_group != supervisor {
        return None;
    }
    if proc_parent_and_group(supervisor)?.0 != borrower_pid {
        return None;
    }
    let cmdline = fs::read(format!("/proc/{supervisor}/cmdline")).ok()?;
    let args = String::from_utf8_lossy(&cmdline);
    args.split('\0')
        .any(|arg| arg == "--build-script-supervisor")
        .then_some(supervisor)
}

struct LoanOwnedPid {
    pid: u32,
    pidfd: std::os::fd::OwnedFd,
}

struct LoanCleanup {
    owned: Vec<LoanOwnedPid>,
    release: PathBuf,
}

impl LoanCleanup {
    fn track(&mut self, pid: u32) -> bool {
        if self.owned.iter().any(|owned| owned.pid == pid) {
            return true;
        }
        match pidfd_for(pid) {
            Some(pidfd) => {
                self.owned.push(LoanOwnedPid { pid, pidfd });
                true
            }
            None => false,
        }
    }

    fn signal(&self, pid: u32, signal: rustix::process::Signal) -> bool {
        self.owned
            .iter()
            .find(|owned| owned.pid == pid)
            .is_some_and(|owned| rustix::process::pidfd_send_signal(&owned.pidfd, signal).is_ok())
    }
}

impl Drop for LoanCleanup {
    fn drop(&mut self) {
        let _ = fs::write(&self.release, "");
        for owned in &self.owned {
            let _ = rustix::process::pidfd_send_signal(&owned.pidfd, rustix::process::Signal::CONT);
        }
        for owned in self.owned.iter().rev() {
            let _ = rustix::process::pidfd_send_signal(&owned.pidfd, rustix::process::Signal::KILL);
        }
        for owned in &self.owned {
            let pid = owned.pid;
            wait_until(|| !process_exists(pid));
        }
    }
}

struct LoanSetup {
    borrower: u32,
    generator: u32,
    supervisor: u32,
    ticket: PathBuf,
}

fn loan_setup(outer_project: &Path, nested_project: &Path) -> Option<LoanSetup> {
    let borrower = read_async_nested_pid(outer_project)?;
    let generator = content_pid(&nested_project.join("buildrs-entered"))?;
    let supervisor = nested_supervisor_pid(generator, borrower)?;
    let ticket = borrower_borrow_ticket(borrower)?;
    Some(LoanSetup {
        borrower,
        generator,
        supervisor,
        ticket,
    })
}

fn wait_for_loan_setup(
    outer_project: &Path,
    nested_project: &Path,
    timeout: Duration,
) -> Option<LoanSetup> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(setup) = loan_setup(outer_project, nested_project) {
            return Some(setup);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn track_loan_setup(cleanup: &mut LoanCleanup, setup: &LoanSetup) -> bool {
    let borrower = cleanup.track(setup.borrower);
    let supervisor = cleanup.track(setup.supervisor);
    let generator = cleanup.track(setup.generator);
    borrower && supervisor && generator
}

fn proc_session(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit(')').next()?.split_whitespace();
    let _state = fields.next()?;
    let _parent = fields.next()?;
    let _group = fields.next()?;
    fields.next()?.parse().ok()
}

fn verified_starter_pid(outer_project: &Path, setup: &LoanSetup) -> Option<u32> {
    let starter = content_pid(&outer_project.join("async-starter-pid"))?;
    if proc_parent_and_group(setup.borrower)?.0 != starter {
        return None;
    }
    let (_, starter_group) = proc_parent_and_group(starter)?;
    if starter_group == setup.supervisor {
        return None;
    }
    if proc_session(starter)? != proc_session(setup.supervisor)? {
        return None;
    }
    let cmdline = fs::read(format!("/proc/{starter}/cmdline")).ok()?;
    let args = String::from_utf8_lossy(&cmdline);
    args.split('\0')
        .any(|arg| arg.contains("crabinary-subreaper-starter-v1"))
        .then_some(starter)
}

struct SupervisedLoanLaunch {
    outer: ChildGuard,
    cleanup: LoanCleanup,
    starter: Option<u32>,
    starter_owned: bool,
    setup: Option<LoanSetup>,
    setup_owned: bool,
    handback: OuterHandback,
    borrow_locked: bool,
}

fn start_supervised_loan(
    outer_project: &Project,
    nested_project: &Project,
    temp: &PermitDir,
) -> TestResult<SupervisedLoanLaunch> {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    write_supervised_loan_projects(&outer_project.0, &nested_project.0, temp, &cli, &adapter)?;
    let release_path = nested_project.0.join("release-buildrs");
    let mut cleanup = LoanCleanup {
        owned: Vec::new(),
        release: release_path,
    };
    let store = temp.base.join("store");
    let mut outer = spawn_async_loan_build(&outer_project.0, temp, &cli, &adapter, &store)?;
    let setup = wait_for_loan_setup(&outer_project.0, &nested_project.0, Duration::from_secs(20));
    let starter = setup
        .as_ref()
        .and_then(|setup| verified_starter_pid(&outer_project.0, setup));
    let setup_owned = setup
        .as_ref()
        .is_some_and(|setup| track_loan_setup(&mut cleanup, setup));
    let starter_owned = starter.is_some_and(|pid| cleanup.track(pid));
    let handback = setup.as_ref().map_or(OuterHandback::TimedOut, |setup| {
        observe_outer_handback(
            &mut outer,
            &outer_project.0,
            &setup.ticket,
            Duration::from_secs(20),
        )
    });
    let borrow_locked = setup
        .as_ref()
        .is_some_and(|setup| matches!(ticket_locked(&setup.ticket), Ok(true)));
    Ok(SupervisedLoanLaunch {
        outer,
        cleanup,
        starter,
        starter_owned,
        setup,
        setup_owned,
        handback,
        borrow_locked,
    })
}

fn wait_for_borrow_waiter(ticket: &Path, timeout: Duration) -> bool {
    let inode = fs::metadata(ticket).map_or(0, |meta| meta.ino());
    inode != 0 && wait_until_timeout(timeout, || borrow_waiter_present(inode))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeldParent {
    BlockedOnBorrow,
    AdvancedWhileHeld,
    SupervisorEscaped,
    GeneratorEndedWhileHeld,
    TimedOut,
}

fn observe_parent_blocked_while_supervisor_held(
    outer: &mut ChildGuard,
    outer_project: &Path,
    ticket: &Path,
    supervisor: u32,
    generator: u32,
    timeout: Duration,
) -> HeldParent {
    let inode = fs::metadata(ticket).map_or(0, |meta| meta.ino());
    let deadline = Instant::now() + timeout;
    loop {
        if !process_exists(generator) {
            return HeldParent::GeneratorEndedWhileHeld;
        }
        if proc_state(supervisor).as_deref() != Some("T") {
            return HeldParent::SupervisorEscaped;
        }
        let finished = outer
            .child_mut()
            .is_ok_and(|child| matches!(child.try_wait(), Ok(Some(_))));
        if finished || library_built(outer_project) {
            return HeldParent::AdvancedWhileHeld;
        }
        if inode != 0 && borrow_waiter_present(inode) && matches!(ticket_locked(ticket), Ok(true)) {
            return HeldParent::BlockedOnBorrow;
        }
        if Instant::now() >= deadline {
            return HeldParent::TimedOut;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

struct HeldSupervision {
    borrower_gone: bool,
    generator_alive: bool,
    supervisor_held: bool,
    blocked: HeldParent,
}

fn hold_supervisor_after_borrower_death(
    launch: &mut SupervisedLoanLaunch,
    outer_project: &Path,
) -> HeldSupervision {
    let borrower_pid = launch.setup.as_ref().map(|setup| setup.borrower);
    let generator_pid = launch.setup.as_ref().map(|setup| setup.generator);
    let supervisor_pid = launch.setup.as_ref().map(|setup| setup.supervisor);
    let stopped = supervisor_pid
        .is_some_and(|pid| launch.cleanup.signal(pid, rustix::process::Signal::STOP))
        && supervisor_pid.is_some_and(|pid| wait_until(|| proc_state(pid).as_deref() == Some("T")));
    let borrower_gone = borrower_pid
        .is_some_and(|pid| launch.cleanup.signal(pid, rustix::process::Signal::KILL))
        && borrower_pid.is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let generator_alive = generator_pid.is_some_and(process_exists);
    let supervisor_held =
        stopped && supervisor_pid.is_some_and(|pid| proc_state(pid).as_deref() == Some("T"));
    let blocked = match (&launch.setup, supervisor_pid, generator_pid) {
        (Some(setup), Some(supervisor), Some(generator)) => {
            observe_parent_blocked_while_supervisor_held(
                &mut launch.outer,
                outer_project,
                &setup.ticket,
                supervisor,
                generator,
                Duration::from_secs(20),
            )
        }
        _ => HeldParent::TimedOut,
    };
    HeldSupervision {
        borrower_gone,
        generator_alive,
        supervisor_held,
        blocked,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParentAdvance {
    WhileGeneratorGated,
    AfterGeneratorGone,
    TimedOut,
}

fn observe_parent_relative_to_generator(
    outer: &mut ChildGuard,
    outer_project: &Path,
    generator_pid: Option<u32>,
    timeout: Duration,
) -> ParentAdvance {
    let Some(generator_pid) = generator_pid else {
        return ParentAdvance::TimedOut;
    };
    let deadline = Instant::now() + timeout;
    loop {
        if !process_exists(generator_pid) {
            return ParentAdvance::AfterGeneratorGone;
        }
        let finished = outer
            .child_mut()
            .is_ok_and(|child| matches!(child.try_wait(), Ok(Some(_))));
        if finished || library_built(outer_project) {
            return ParentAdvance::WhileGeneratorGated;
        }
        if Instant::now() >= deadline {
            return ParentAdvance::TimedOut;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn disconnecting_last_client_after_generator_exit_cancels_the_live_loan() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let outer_project = Project::new()?;
    let nested_project = Project::new()?;
    let temp = PermitDir::new()?;
    let cli = fs::canonicalize(cli_binary()?)?;
    let adapter = fs::canonicalize(adapter_binary()?)?;
    let workspace = fs::canonicalize(&outer_project.0)?;
    let release_path = nested_project.0.join("release-buildrs");
    let mut cleanup = LoanCleanup {
        owned: Vec::new(),
        release: release_path.clone(),
    };
    write_async_loan_projects(&workspace, &nested_project.0, &temp, &cli, &adapter)?;
    let mut request = outer_project.request(CliCommand::Check, &["-j1"]);
    request.workspace_root = workspace.clone();
    request.trust = WorkspaceTrust::Trusted(TrustGrant::full(workspace.clone()));
    let key = inputs::Options::parse(&request)?.key(&request)?;
    let timeout = Duration::from_secs(60);
    let teardown = Duration::from_secs(10);
    let (mut coordinator, holder) = spawn_exit_coordinator(&cli, &workspace, timeout)?;
    let subscription = super::super::CoordinatorClient::connect_or_start(&workspace)?
        .subscribe_check(key, &request.args)?;
    let setup = wait_for_loan_setup(&workspace, &nested_project.0, Duration::from_secs(20));
    let setup_owned = setup
        .as_ref()
        .is_some_and(|setup| track_loan_setup(&mut cleanup, setup));
    let handback_waiting = setup
        .as_ref()
        .is_some_and(|setup| wait_for_borrow_waiter(&setup.ticket, Duration::from_secs(20)));
    let disconnected = subscription.cancel().is_ok();
    drop(holder);
    let borrower_pid = setup.as_ref().map(|setup| setup.borrower);
    let generator_pid = setup.as_ref().map(|setup| setup.generator);
    let supervisor_pid = setup.as_ref().map(|setup| setup.supervisor);
    let generator_gone = generator_pid
        .is_some_and(|pid| wait_until_timeout(Duration::from_secs(20), || !process_exists(pid)));
    let borrower_gone = borrower_pid.is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let supervisor_gone = supervisor_pid.is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let output_lock_free = matches!(
        ticket_locked(&nested_project.0.join("target/.crabinary.lock")),
        Ok(false)
    );
    let released_by_test = release_path.exists();
    let coordinator_released =
        wait_exit_coordinator(&mut coordinator, &workspace, teardown).is_ok();
    drop(cleanup);
    drop(coordinator);
    assert!(
        setup_owned,
        "loan processes had no verified retained pidfds"
    );
    assert!(
        handback_waiting,
        "outer generator had not exited into handback on the live borrow ticket"
    );
    assert!(disconnected, "last coordinated client did not disconnect");
    assert!(
        generator_gone,
        "nested generator outlived cancellation from the last client disconnect"
    );
    assert!(borrower_gone, "nested borrower survived the cancellation");
    assert!(
        supervisor_gone,
        "nested supervisor survived the cancellation"
    );
    assert!(
        !released_by_test,
        "nested generator was released by the test gate instead of cancellation"
    );
    assert!(
        output_lock_free,
        "nested output lock remained held after cancellation"
    );
    assert!(
        coordinator_released,
        "coordinator did not release its socket and lock after cancellation"
    );
    Ok(())
}

#[test]
fn parent_waits_for_supervision_to_end_gated_generator_after_borrower_death() -> TestResult {
    let _shared_queue = shared_queue_guard();
    let outer_project = Project::new()?;
    let nested_project = Project::new()?;
    let temp = PermitDir::new()?;
    let mut launch = start_supervised_loan(&outer_project, &nested_project, &temp)?;
    let held = hold_supervisor_after_borrower_death(&mut launch, &outer_project.0);
    let supervisor_pid = launch.setup.as_ref().map(|setup| setup.supervisor);
    let resumed =
        supervisor_pid.is_some_and(|pid| launch.cleanup.signal(pid, rustix::process::Signal::CONT));
    let generator_pid = launch.setup.as_ref().map(|setup| setup.generator);
    let advance_after_resume = observe_parent_relative_to_generator(
        &mut launch.outer,
        &outer_project.0,
        generator_pid,
        Duration::from_secs(20),
    );
    let generator_gone = generator_pid.is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let supervisor_gone = supervisor_pid.is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let starter_gone = launch
        .starter
        .is_some_and(|pid| wait_until(|| !process_exists(pid)));
    let outer_outcome = launch.outer.wait_timeout(Duration::from_secs(20));
    let outer_built = library_built(&outer_project.0);
    let setup_owned = launch.setup_owned;
    let starter_owned = launch.starter_owned;
    let handback = launch.handback;
    let borrow_locked = launch.borrow_locked;
    drop(launch);
    assert!(
        setup_owned,
        "loan processes had no verified retained pidfds"
    );
    assert!(
        starter_owned,
        "borrower starter had no verified retained pidfd"
    );
    assert!(
        matches!(handback, OuterHandback::WaitingOnBorrow),
        "outer generator had not exited into handback on the live borrow ticket: {handback:?}"
    );
    assert!(borrow_locked, "borrow ticket was not locked while gated");
    assert!(
        held.supervisor_held,
        "nested supervisor was not held stopped across the borrower kill"
    );
    assert!(
        held.borrower_gone,
        "only the nested borrower CLI was not killed and observed gone"
    );
    assert!(
        held.generator_alive,
        "nested generator was not still gated and alive after the borrower kill"
    );
    assert!(
        matches!(held.blocked, HeldParent::BlockedOnBorrow),
        "parent was not positively blocked on the borrow ticket while held: {:?}",
        held.blocked
    );
    assert!(resumed, "nested supervisor did not resume from its pidfd");
    assert!(
        matches!(advance_after_resume, ParentAdvance::AfterGeneratorGone),
        "parent next work was not ordered after the generator ended: {advance_after_resume:?}"
    );
    assert!(
        generator_gone,
        "nested generator remained after supervision resumed"
    );
    assert!(
        supervisor_gone,
        "nested supervisor remained after it ended the generator"
    );
    assert!(
        starter_gone,
        "borrower starter remained after supervision ended"
    );
    assert!(
        matches!(outer_outcome, Ok(status) if status.success()),
        "parent build failed after the generator ended: {outer_outcome:?}"
    );
    assert!(
        outer_built,
        "parent build did not complete after the generator ended"
    );
    Ok(())
}

#[test]
fn an_ordinary_waiter_cannot_lock_out_a_nested_single_slot_build() -> TestResult {
    nested_single_slot_queue_case(&NestedQueueCase {
        nested_args: &[
            "build",
            "--lib",
            "--message-format=json",
            "--locked",
            "--target-dir=target",
            "-j1",
        ],
        preflight_json: true,
        contender_spoof_observe: true,
    })
}

#[test]
fn programs_and_test_harnesses_can_lock_the_completed_build_root() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() {
    let lock = std::fs::File::open("target/.crabinary.lock").unwrap();
    lock.try_lock().unwrap();
    std::fs::write("acquired", "ready").unwrap();
}
#[test] fn unlocked() { main(); }"#,
    )?;
    for args in [
        &["run", "--locked", "--target-dir=target"][..],
        &["test", "--locked", "--bin=probe", "--target-dir=target"][..],
    ] {
        let out = run_cli_output(&p.0, &store.0, args)?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read(p.0.join("acquired"))?, b"ready");
        fs::remove_file(p.0.join("acquired"))?;
    }
    Ok(())
}

#[test]
fn script_error_preserves_compiler_diagnostics_and_failed_json_terminator() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}")?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() { let unused_probe = 1; println!("cargo::error=boom"); }"#,
    )?;
    let out = run_cli_output(
        &p.0,
        &store.0,
        &["build", "--locked", "--message-format=json"],
    )?;
    assert_eq!(out.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&out.stderr).contains("boom"));
    let records = parse_json_lines(&String::from_utf8(out.stdout)?)?;
    assert!(records.iter().any(|record| {
        record.get("reason").and_then(Json::as_str) == Some("compiler-message")
            && record
                .get("message")
                .and_then(|message| message.get("code"))
                .and_then(|code| code.get("code"))
                .and_then(Json::as_str)
                == Some("unused_variables")
    }));
    let last = records.last().ok_or("missing build result")?;
    assert_eq!(
        last.get("reason").and_then(Json::as_str),
        Some("build-finished")
    );
    assert_eq!(last.get("success").and_then(Json::as_bool), Some(false));
    Ok(())
}

fn host_library_manifest(store: &Path) -> TestResult<GenerationManifest> {
    for dir in fs::read_dir(store.join("generations"))? {
        let dir = dir?;
        if dir.file_type()?.is_dir()
            && let Some(manifest) = find_host_library(&dir.path())?
        {
            return Ok(manifest);
        }
    }
    Err("no host library generation".into())
}

fn find_host_library(dir: &Path) -> TestResult<Option<GenerationManifest>> {
    for file in fs::read_dir(dir)? {
        let path = file?.path();
        if path.extension().is_none_or(|ext| ext != "manifest") {
            continue;
        }
        let manifest = GenerationManifest::decode(&fs::read(path)?)?;
        if manifest
            .artifacts
            .iter()
            .any(|entry| entry.kind == ArtifactKind::Rlib)
        {
            return Ok(Some(manifest));
        }
    }
    Ok(None)
}

#[test]
fn host_links_demand_the_unchanged_build_dependency_projection() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::create_dir_all(p.0.join("helper/src"))?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[build-dependencies]\nhelper={path='helper'}\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("Cargo.lock"),
        "version=4\n[[package]]\nname='helper'\nversion='0.1.0'\n[[package]]\nname='probe'\nversion='0.1.0'\ndependencies=['helper']\n",
    )?;
    fs::write(
        p.0.join("helper/Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\nedition='2024'\n",
    )?;
    fs::write(
        p.0.join("helper/src/lib.rs"),
        "#[unsafe(no_mangle)] pub extern \"C\" fn host_library_answer() -> i32 { 41 }",
    )?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}")?;
    let mut prior = None;
    for increment in [1, 2] {
        fs::write(
            p.0.join("build.rs"),
            format!(
                r#"fn main() {{ std::fs::write("actual", (helper::host_library_answer() + {increment}).to_string()).unwrap(); }}"#
            ),
        )?;
        let output = run_policy_cli(&p.0, &store.0, &["check", "--locked"], "174")?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(p.0.join("actual"))?,
            (41 + increment).to_string()
        );
        let manifest = host_library_manifest(&store.0)?;
        let index = projection_index(&manifest).ok_or("missing host projection")?;
        let entry = &manifest.artifacts[index];
        assert_eq!(entry.optional_omitted, increment == 1);
        if let Some(first) = prior {
            assert_eq!(first, entry.logical_path);
            let blob = GenerationStore::open(store.0.clone())?.blob_path(entry.blob_digest);
            assert!(String::from_utf8_lossy(&fs::read(blob)?).contains("host_library_answer"));
        }
        prior = Some(entry.logical_path.clone());
    }
    Ok(())
}

#[test]
fn admitted_projection_survives_reader_until_next_unused_hit() -> TestResult {
    let p = Project::new()?;
    let store = Scratch::new()?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}")?;
    run_cli_with_policy(&p.0, &store.0, "174")?;
    let (_, first) = link_manifest(&store.0)?;
    let pins = pin_generation_locks(&store.0)?;
    assert!(!pins.is_empty());
    force_relink(&p.0.join("target"))?;
    run_cli_with_policy(&p.0, &store.0, "174")?;
    let (_, busy) = link_manifest(&store.0)?;
    assert!(busy.artifacts[projection_index(&busy).ok_or("missing omission")?].optional_omitted);
    drop(pins);
    run_cli_with_policy(&p.0, &store.0, "174")?;
    let (_, completed) = link_manifest(&store.0)?;
    assert_eq!(first.generation_key(), completed.generation_key());
    assert!(
        !completed.artifacts[projection_index(&completed).ok_or("missing value")?].optional_omitted
    );
    Ok(())
}

#[test]
fn waiting_scheduler_thread_does_not_charge_a_sibling_process() -> TestResult {
    let before = crate::measurement::self_cpu_time()?;
    let start = super::super::dag::thread_cpu_time()?;
    let sibling = thread::spawn(|| {
        std::process::Command::new("sh")
            .args(["-c", "i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done"])
            .status()
    });
    let status = sibling.join().map_err(|_| "child worker panicked")??;
    let own = super::super::dag::thread_cpu_time()?.saturating_sub(start);
    let tree = crate::measurement::self_cpu_time()?
        .saturating_since(before)
        .total();
    let tick = Duration::from_secs(1) / u32::try_from(rustix::param::clock_ticks_per_second())?;
    assert!(status.success());
    assert!(
        tree > own + tick,
        "waiting thread {own:?} charged for tree {tree:?}"
    );
    Ok(())
}

#[test]
fn second_demand_retries_enrichment_after_reader_release() -> TestResult {
    let p = Project::new()?;
    let scratch = PermitDir::new()?;
    let store = GenerationStore::open(scratch.base.join("store"))?;
    fs::write(p.0.join("src/main.rs"), "fn main() {}")?;
    let request = p.request(CliCommand::Build, &[]);
    let options = super::super::inputs::Options::parse(&request)?;
    let run = || -> TestResult {
        let policy = super::super::policy::AdmittedPolicy::from_kind(
            &store,
            CachePolicyKind::SecondRequest174,
            &request,
            admitted_config(&request)?,
        )?;
        let mut messages = Vec::new();
        let result = super::super::dag::execute(&request, &options, policy, &mut messages)?;
        assert_eq!(
            result.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&messages)
        );
        Ok(())
    };
    run()?;
    let (_, first) = link_manifest(store.root())?;
    assert!(
        first.artifacts[projection_index(&first).ok_or("missing initial omission")?]
            .optional_omitted
    );
    let capture = first
        .artifacts
        .iter()
        .find(|artifact| artifact.logical_path.ends_with("/link"))
        .ok_or("missing link capture")?;
    let path = crate::cache::remap_from_logical(&capture.logical_path, &p.0, options.build_dir());
    fs::remove_file(path.with_file_name("linked"))?;
    let pins = pin_generation_locks(store.root())?;
    assert!(!pins.is_empty());
    super::super::dag::ON_READER_CONTENTION.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || drop(pins)));
    });
    run()?;
    assert!(
        super::super::dag::ON_READER_CONTENTION.with(|slot| slot.borrow_mut().take().is_none())
    );
    let (_, second) = link_manifest(store.root())?;
    assert_eq!(first.generation_key(), second.generation_key());
    assert!(
        !second.artifacts[projection_index(&second).ok_or("missing projection")?].optional_omitted
    );
    Ok(())
}
