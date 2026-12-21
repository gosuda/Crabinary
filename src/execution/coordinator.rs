use super::{
    CliCommand, CliOutcome, CliRequest, CoordinatorKey, CrabinaryError, Result, dag,
    inputs::{self, Options},
    invalid, io,
    permit::PermitPool,
    policy::{AdmittedPolicy, policy_kind_from_env},
    text,
};
use crate::adapter::{
    ConfigId, ReuseDecision, SavedDisk, SnapshotHash, TrustGrant, UnitId, WorkExplanationRecord,
    WorkspaceTrust,
};
use crate::cache::{CachePolicyKind, GenerationStore, default_store_dir};
use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, WireWriter, read_frame, write_frame};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::os::unix::{
    fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    net::{UnixListener, UnixStream},
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

struct Endpoint {
    _dir: File,
    socket: PathBuf,
    lock: PathBuf,
}

impl Endpoint {
    fn new(root: &Path) -> Result<Self> {
        let uid = rustix::process::geteuid().as_raw();
        let dir = std::env::temp_dir().join(format!("crabinary-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(io(err)),
        }
        let meta = fs::symlink_metadata(&dir).map_err(io)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
            return Err(invalid("insecure coordinator directory"));
        }
        let file = File::open(&dir).map_err(io)?;
        let hash = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
        let name = format!("{}.sock", &hash[..16]);
        let mut socket = dir.join(&name);
        if socket.as_os_str().len() >= 108 {
            socket = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd())).join(name);
        }
        Ok(Self {
            _dir: file,
            lock: socket.with_extension("lock"),
            socket,
        })
    }
}

fn same_inode(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn path_matches(file: &File, path: &Path) -> Result<bool> {
    let opened = file.metadata().map_err(io)?;
    match fs::symlink_metadata(path) {
        Ok(current) => Ok(same_inode(&opened, &current)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io(err)),
    }
}

/// Workspace address used to join active saved-disk checks and builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorClient {
    workspace_root: PathBuf,
}

impl CoordinatorClient {
    /// Connects to a live coordinator, starting a process under the workspace lock if absent.
    ///
    /// # Errors
    /// Returns a transport, directory permission or startup error.
    pub fn connect_or_start(workspace_root: &Path) -> Result<Self> {
        let root = workspace_root.canonicalize().map_err(io)?;
        let endpoint = Endpoint::new(&root)?;
        if UnixStream::connect(&endpoint.socket).is_err() {
            let mut child = Command::new(inputs::binary(false)?)
                .arg("--coordinator")
                .arg(&root)
                .env_remove("CRABINARY_LSP_TRUSTED_ROOT")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .map_err(io)?;
            let mut ready = child
                .stdout
                .take()
                .ok_or_else(|| invalid("missing coordinator readiness pipe"))?;
            thread::spawn(move || child.wait());
            ready.read_exact(&mut [0]).map_err(io)?;
        }
        Ok(Self {
            workspace_root: root,
        })
    }

    /// The canonical workspace this client addresses.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Subscribes to a check or build with identical inputs, checks and permissions.
    ///
    /// # Errors
    /// Fails on a disconnected coordinator, a malformed reply or insufficient trust.
    pub fn subscribe_check(
        &self,
        key: CoordinatorKey,
        args: &[String],
    ) -> Result<CoordinatorSubscription> {
        let requested_kind = policy_kind_from_env()?;
        self.subscribe_check_with_policy(key, args, requested_kind)
    }

    /// Subscribes to a check or build with identical inputs, checks, permissions and storage policy.
    ///
    /// # Errors
    /// Fails on a disconnected coordinator, a malformed reply or insufficient trust.
    pub(super) fn subscribe_check_with_policy(
        &self,
        key: CoordinatorKey,
        args: &[String],
        requested_kind: CachePolicyKind,
    ) -> Result<CoordinatorSubscription> {
        let cwd = std::env::current_dir().map_err(io)?;
        let request = CliRequest {
            command: if key.check_only {
                CliCommand::Check
            } else {
                CliCommand::Build
            },
            workspace_root: if cwd.starts_with(&self.workspace_root) {
                cwd
            } else {
                self.workspace_root.clone()
            },
            args: args.to_vec(),
            trust: key.trust.clone(),
        };
        let options = Options::parse(&request)?;
        let (plan, ..) = options.plan(&request, &inputs::binary(true)?)?;
        if plan.snapshot != key.snapshot {
            return Err(invalid("stale coordinator snapshot"));
        }
        let unit_id = *plan
            .roots
            .first()
            .ok_or_else(|| invalid("missing planned root"))?;
        drop(plan);
        let mut subscription = self.subscribe(SubscriptionRequest {
            key,
            args,
            cwd: &request.workspace_root,
            jobs: options.jobs,
            requested_kind,
        })?;
        subscription.unit_id = unit_id;
        Ok(subscription)
    }

    pub(crate) fn subscribe_request(
        &self,
        key: CoordinatorKey,
        request: &CliRequest,
    ) -> Result<CoordinatorSubscription> {
        let jobs = Options::parse(request)?.jobs;
        self.subscribe_at(key, &request.args, &request.workspace_root, jobs)
    }

    pub(super) fn subscribe_at(
        &self,
        key: CoordinatorKey,
        args: &[String],
        cwd: &Path,
        jobs: usize,
    ) -> Result<CoordinatorSubscription> {
        self.subscribe(SubscriptionRequest {
            key,
            args,
            cwd,
            jobs,
            requested_kind: policy_kind_from_env()?,
        })
    }

    fn subscribe(&self, request: SubscriptionRequest<'_>) -> Result<CoordinatorSubscription> {
        let framed = encode_subscription_request(request, &self.workspace_root)?;
        let endpoint = Endpoint::new(&self.workspace_root)?;
        let (stream, reply) = if let Some(connected) = connect_subscription(&endpoint, &framed)? {
            connected
        } else {
            thread::sleep(Duration::from_millis(5));
            Self::connect_or_start(&self.workspace_root)?;
            connect_subscription(&endpoint, &framed)?
                .ok_or_else(|| invalid("coordinator ended before subscription reply"))?
        };
        let mut r = WireReader::new(&reply);
        let cancel = stream.try_clone().map_err(io)?;
        Ok(CoordinatorSubscription {
            request_id: r.read_u64()?,
            unit_id: UnitId(SnapshotHash::decode(&mut r)?),
            stream: Arc::new(Mutex::new(SubscriberState {
                stream,
                buffer: Vec::new(),
                output: Vec::new(),
            })),
            cancel: Arc::new(cancel),
        })
    }
}

struct SubscriptionRequest<'a> {
    key: CoordinatorKey,
    args: &'a [String],
    cwd: &'a Path,
    jobs: usize,
    requested_kind: CachePolicyKind,
}

fn encode_subscription_request(request: SubscriptionRequest<'_>, root: &Path) -> Result<Vec<u8>> {
    let SubscriptionRequest {
        key,
        args,
        cwd,
        jobs,
        requested_kind,
    } = request;
    let cwd = cwd.canonicalize().map_err(io)?;
    let invocation = cwd.strip_prefix(root).unwrap_or(&cwd);
    let CoordinatorKey {
        snapshot,
        config_id,
        trust,
        check_only,
        requested_outputs_hash,
    } = key;
    let WorkspaceTrust::Trusted(grant) = trust else {
        return Err(invalid("untrusted coordinator request"));
    };
    let mut payload = vec![0; 4];
    let mut w = WireWriter::new(&mut payload);
    snapshot.0.encode(&mut w);
    config_id.0.encode(&mut w);
    requested_outputs_hash.encode(&mut w);
    w.write_bool(check_only);
    w.write_u8(grant.capabilities());
    w.write_str(text(&grant.workspace_root)?)?;
    w.write_u8(requested_kind.as_tag());
    w.write_str(text(invocation)?)?;
    w.write_u64(u64::try_from(jobs).map_err(|_| invalid("job limit too large"))?);
    for arg in args {
        w.write_str(arg)?;
    }
    let len =
        u32::try_from(payload.len() - 4).map_err(|_| invalid("coordinator request too large"))?;
    payload[..4].copy_from_slice(&len.to_le_bytes());
    Ok(payload)
}

fn retryable_connect(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
    )
}

fn retryable_disconnect(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::NotConnected
    )
}

const TRANSFER_TIMEOUT: Duration = Duration::from_secs(5);

struct Transfer<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
    renew_on_progress: bool,
}

impl<'a> Transfer<'a> {
    fn new(stream: &'a UnixStream) -> Self {
        Self {
            stream,
            deadline: Instant::now() + TRANSFER_TIMEOUT,
            renew_on_progress: false,
        }
    }

    fn for_result(stream: &'a UnixStream) -> Self {
        Self {
            stream,
            deadline: Instant::now() + TRANSFER_TIMEOUT,
            renew_on_progress: true,
        }
    }

    fn remaining(&self) -> std::io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| std::io::ErrorKind::TimedOut.into())
    }
}

impl Read for Transfer<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(bytes)
    }
}

impl Write for Transfer<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        let written = self.stream.write(bytes)?;
        if self.renew_on_progress && written > 0 {
            self.deadline = Instant::now() + TRANSFER_TIMEOUT;
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

fn read_subscription_header(stream: &mut UnixStream, reply: &mut [u8; 40]) -> Result<bool> {
    let mut filled = 0;
    while filled < reply.len() {
        match stream.read(&mut reply[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(io(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)));
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) if filled == 0 && retryable_disconnect(err.kind()) => {
                return Ok(false);
            }
            Err(err) => return Err(io(err)),
        }
    }
    Ok(true)
}

fn connect_subscription(
    endpoint: &Endpoint,
    framed: &[u8],
) -> Result<Option<(UnixStream, [u8; 40])>> {
    let mut stream = match UnixStream::connect(&endpoint.socket) {
        Ok(stream) => stream,
        Err(err) if retryable_connect(err.kind()) => return Ok(None),
        Err(err) => return Err(io(err)),
    };
    if let Err(err) = Transfer::new(&stream).write_all(framed) {
        if retryable_disconnect(err.kind()) {
            return Ok(None);
        }
        return Err(io(err));
    }
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(io)?;
    let mut reply = [0u8; 40];
    if read_subscription_header(&mut stream, &mut reply)? {
        Ok(Some((stream, reply)))
    } else {
        Ok(None)
    }
}

struct Reply {
    frame: Vec<u8>,
    output: Vec<u8>,
}

fn read_output(inline: &str, collected: Vec<u8>) -> Result<Cow<'_, str>> {
    if collected.is_empty() {
        return Ok(Cow::Borrowed(inline));
    }
    if !inline.is_empty() {
        return Err(invalid("mixed inline and streamed output"));
    }
    String::from_utf8(collected)
        .map(Cow::Owned)
        .map_err(|err| CrabinaryError::WireInvalidUtf8(err.utf8_error()))
}

#[derive(Debug)]
struct SubscriberState {
    stream: UnixStream,
    buffer: Vec<u8>,
    output: Vec<u8>,
}

/// A single subscription. Dropping the last clone releases only this subscriber's connection.
#[derive(Clone, Debug)]
pub struct CoordinatorSubscription {
    /// Unique identifier of this subscriber.
    pub request_id: u64,
    /// Root unit being observed.
    pub unit_id: UnitId,
    stream: Arc<Mutex<SubscriberState>>,
    cancel: Arc<UnixStream>,
}
impl PartialEq for CoordinatorSubscription {
    fn eq(&self, other: &Self) -> bool {
        self.request_id == other.request_id && self.unit_id == other.unit_id
    }
}
impl Eq for CoordinatorSubscription {}

impl CoordinatorSubscription {
    /// Polls this subscription without abandoning an incomplete request on timeout.
    ///
    /// # Errors
    /// Returns a disconnected transport, protocol error or failed workspace operation.
    pub fn poll_result(&mut self, timeout: Duration) -> Result<Option<CliOutcome>> {
        let Some(reply) = self.poll_frame(timeout, &mut std::io::sink(), None)? else {
            return Ok(None);
        };
        let (outcome, _, _) = self.decode_terminal(&reply.frame, reply.output)?;
        Ok(Some(outcome))
    }

    pub(super) fn wait_terminal<'a>(
        &self,
        frame: &'a mut Vec<u8>,
    ) -> Result<(CliOutcome, Cow<'a, str>, &'a [u8])> {
        loop {
            if let Some(reply) =
                self.poll_frame(Duration::from_secs(60), &mut std::io::stderr(), None)?
            {
                *frame = reply.frame;
                return self.decode_terminal(frame, reply.output);
            }
        }
    }

    fn decode_terminal<'a>(
        &self,
        frame: &'a [u8],
        collected_output: Vec<u8>,
    ) -> Result<(CliOutcome, Cow<'a, str>, &'a [u8])> {
        let (exit_code, mut reader) = decode_status(frame)?;
        let output = read_output(reader.read_str()?, collected_output)?;
        let messages = reader.read_bytes()?;
        let mut explanations = Vec::new();
        while !reader.is_empty() {
            let mut record = WorkExplanationRecord::decode(&mut reader)?;
            record.request_id = self.request_id;
            explanations.push(record);
        }
        let outcome = CliOutcome {
            exit_code,
            explanations,
        };
        Ok((outcome, output, messages))
    }

    pub(crate) fn poll_editor_result(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<(i32, String)>> {
        let Some(reply) =
            self.poll_frame(timeout, &mut std::io::sink(), Some(EDITOR_OUTPUT_LIMIT))?
        else {
            return Ok(None);
        };
        let (exit_code, mut reader) = decode_status(&reply.frame)?;
        let inline = reader.read_str()?;
        let delivered_output_len = if reply.output.is_empty() {
            inline.len()
        } else if inline.is_empty() {
            reply.output.len()
        } else {
            reply.output.len().saturating_add(inline.len())
        };
        if delivered_output_len > EDITOR_OUTPUT_LIMIT {
            return Err(CrabinaryError::WireLengthExceeded {
                length: delivered_output_len,
                limit: EDITOR_OUTPUT_LIMIT,
            });
        }
        reader.read_bytes()?;
        while !reader.is_empty() {
            WorkExplanationRecord::decode(&mut reader)?;
        }
        Ok(Some((
            exit_code,
            read_output(inline, reply.output)?.into_owned(),
        )))
    }

    fn poll_frame(
        &self,
        timeout: Duration,
        messages: &mut impl Write,
        output_limit: Option<usize>,
    ) -> Result<Option<Reply>> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = loop {
            match self.stream.try_lock() {
                Ok(state) => break state,
                Err(TryLockError::Poisoned(_)) => return Err(invalid("subscriber lock poisoned")),
                Err(TryLockError::WouldBlock) => {
                    if let Some(expiry) = deadline {
                        let remaining = expiry.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return Ok(None);
                        }
                        thread::sleep(remaining.min(Duration::from_millis(1)));
                    } else {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            }
        };
        #[cfg(test)]
        run_wait_hook();
        while read_response_frame(&mut state, deadline)? {
            match state.buffer[0] {
                RESULT => {
                    return Ok(Some(Reply {
                        frame: std::mem::take(&mut state.buffer),
                        output: std::mem::take(&mut state.output),
                    }));
                }
                OUTPUT => {
                    let SubscriberState { buffer, output, .. } = &mut *state;
                    if let Some(limit) = output_limit {
                        let chunk = &buffer[RESPONSE_HEADER..];
                        let length = output.len().saturating_add(chunk.len());
                        if length > limit {
                            return Err(CrabinaryError::WireLengthExceeded { length, limit });
                        }
                    }
                    output.extend_from_slice(&buffer[RESPONSE_HEADER..]);
                }
                MESSAGE => messages
                    .write_all(&state.buffer[RESPONSE_HEADER..])
                    .map_err(io)?,
                _ => return Err(invalid("unknown coordinator response")),
            }
            state.buffer.clear();
            if matches!(deadline, Some(expiry) if Instant::now() >= expiry) {
                break;
            }
        }
        Ok(None)
    }

    /// Releases this subscriber without cancelling another subscriber's work.
    ///
    /// # Errors
    /// Reports a failed socket shutdown.
    pub fn cancel(self) -> Result<()> {
        self.cancel.shutdown(std::net::Shutdown::Both).map_err(io)
    }
}

fn timeout_kind(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

fn response_size(buffer: &[u8]) -> Result<usize> {
    if buffer.len() < RESPONSE_HEADER {
        return Ok(RESPONSE_HEADER);
    }
    let size = WireReader::new(&buffer[1..]).read_count()?;
    if size > DEFAULT_MAX_FRAME_BYTES {
        return Err(CrabinaryError::WireLengthExceeded {
            length: size,
            limit: DEFAULT_MAX_FRAME_BYTES,
        });
    }
    Ok(RESPONSE_HEADER + size)
}

fn read_response_frame(state: &mut SubscriberState, deadline: Option<Instant>) -> Result<bool> {
    let mut attempted_read = false;
    loop {
        let missing = response_size(&state.buffer)? - state.buffer.len();
        if missing == 0 {
            return Ok(true);
        }
        let remaining = deadline.map(|expiry| expiry.saturating_duration_since(Instant::now()));
        if attempted_read && remaining.is_some_and(|duration| duration.is_zero()) {
            return Ok(false);
        }
        let read_timeout = remaining.map(|duration| duration.max(Duration::from_micros(1)));
        state.stream.set_read_timeout(read_timeout).map_err(io)?;
        attempted_read = true;
        let mut chunk = [0; 8192];
        let count = chunk.len().min(missing);
        match state.stream.read(&mut chunk[..count]) {
            Ok(0) if state.buffer.is_empty() => {
                return Err(invalid("coordinator ended without result"));
            }
            Ok(0) => return Err(io(std::io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => state.buffer.extend_from_slice(&chunk[..n]),
            Err(err) if timeout_kind(&err) => return Ok(false),
            Err(err) => return Err(io(err)),
        }
    }
}

fn decode_status(frame: &[u8]) -> Result<(i32, WireReader<'_>)> {
    let mut reader = WireReader::new(&frame[1..]);
    let mut payload = WireReader::new(reader.read_bytes()?);
    if !reader.is_empty() {
        return Err(invalid("trailing coordinator response bytes"));
    }
    if !payload.read_bool()? {
        return Err(CrabinaryError::Process {
            program: "coordinator".into(),
            detail: payload.read_str()?.to_owned(),
        });
    }
    Ok((payload.read_i32()?, payload))
}

struct Completed {
    outcome: CliOutcome,
    messages: Vec<u8>,
    diagnostics: String,
    machine: String,
}

type Completion = Result<Completed>;

struct Job {
    kind: CachePolicyKind,
    policy: AdmittedPolicy,
    completion: OnceLock<Completion>,
    cancelled: AtomicBool,
}

struct JobEntry {
    job: Arc<Job>,
    subscribers: usize,
    last_departure: Instant,
}

type Jobs = Mutex<HashMap<CoordinatorKey, JobEntry>>;

fn join_or_admit(
    jobs: &Jobs,
    request: &CliRequest,
    key: &CoordinatorKey,
    requested_kind: CachePolicyKind,
) -> Result<(Arc<Job>, bool)> {
    let mut active = jobs
        .lock()
        .map_err(|_| invalid("coordinator lock poisoned"))?;
    if let Some(existing) = active.get_mut(key) {
        if existing.job.kind == requested_kind {
            existing.subscribers += 1;
            return Ok((Arc::clone(&existing.job), true));
        }
        return Err(invalid(
            "storage policy does not match active coordinator job",
        ));
    }
    let store = GenerationStore::open(default_store_dir()?)?;
    let policy = AdmittedPolicy::from_kind(&store, requested_kind, request, key.config_id)?;
    let job = Arc::new(Job {
        kind: requested_kind,
        policy,
        completion: OnceLock::new(),
        cancelled: AtomicBool::new(false),
    });
    active.insert(
        key.clone(),
        JobEntry {
            job: Arc::clone(&job),
            subscribers: 1,
            last_departure: Instant::now(),
        },
    );
    Ok((job, false))
}

struct EndpointCleanup {
    socket: PathBuf,
    socket_id: (u64, u64),
    lock: PathBuf,
    lock_file: File,
}

impl EndpointCleanup {
    fn lock_matches(&self) -> bool {
        path_matches(&self.lock_file, &self.lock).unwrap_or(false)
    }

    fn socket_matches(&self) -> bool {
        fs::symlink_metadata(&self.socket)
            .is_ok_and(|meta| (meta.dev(), meta.ino()) == self.socket_id)
    }

    fn unlink_socket(&self) {
        if self.lock_matches() && self.socket_matches() {
            let _ = fs::remove_file(&self.socket);
        }
    }
}

impl Drop for EndpointCleanup {
    fn drop(&mut self) {
        self.unlink_socket();
        if self.lock_matches() {
            let _ = fs::remove_file(&self.lock);
        }
    }
}

enum LockClaim {
    Leader(File),
    Existing,
}

fn prepare_leader(endpoint: &Endpoint, lock: File) -> Result<Option<LockClaim>> {
    if !path_matches(&lock, &endpoint.lock)? {
        return Ok(None);
    }
    let bound = match fs::symlink_metadata(&endpoint.socket) {
        Ok(meta) if meta.file_type().is_socket() => meta,
        Ok(_) => return Err(invalid("coordinator endpoint is not a socket")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(LockClaim::Leader(lock)));
        }
        Err(err) => return Err(io(err)),
    };
    match UnixStream::connect(&endpoint.socket) {
        Ok(_) => return Ok(Some(LockClaim::Existing)),
        Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io(err)),
    }
    if !path_matches(&lock, &endpoint.lock)? {
        return Ok(None);
    }
    match fs::symlink_metadata(&endpoint.socket) {
        Ok(current) if same_inode(&bound, &current) => {
            fs::remove_file(&endpoint.socket).map_err(io)?;
            Ok(Some(LockClaim::Leader(lock)))
        }
        Ok(_) => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io(err)),
    }
}

fn try_claim(endpoint: &Endpoint, lock: File) -> Result<Option<LockClaim>> {
    match lock.try_lock() {
        Ok(()) => prepare_leader(endpoint, lock),
        Err(std::fs::TryLockError::WouldBlock) => {
            if path_matches(&lock, &endpoint.lock)? && UnixStream::connect(&endpoint.socket).is_ok()
            {
                return Ok(Some(LockClaim::Existing));
            }
            #[cfg(test)]
            run_wait_hook();
            Ok(None)
        }
        Err(std::fs::TryLockError::Error(err)) => Err(io(err)),
    }
}

fn claim_lock(endpoint: &Endpoint) -> Result<LockClaim> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&endpoint.lock)
            .map_err(io)?;
        if let Some(claim) = try_claim(endpoint, lock)? {
            return Ok(claim);
        }
        if Instant::now() >= deadline {
            return Err(invalid("coordinator startup timeout"));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

struct Incoming {
    key: CoordinatorKey,
    request: CliRequest,
    requested_kind: CachePolicyKind,
    jobs: usize,
}

fn decode_request(root: &Path, frame: &[u8]) -> Result<Incoming> {
    let mut r = WireReader::new(frame);
    let snapshot = SavedDisk(SnapshotHash::decode(&mut r)?);
    let config_id = ConfigId(SnapshotHash::decode(&mut r)?);
    let requested_outputs_hash = SnapshotHash::decode(&mut r)?;
    let check_only = r.read_bool()?;
    let mask = r.read_u8()?;
    let trust = WorkspaceTrust::Trusted(TrustGrant::with_capabilities(
        PathBuf::from(r.read_str()?),
        mask,
    ));
    let requested_kind = CachePolicyKind::from_tag(r.read_u8()?)
        .ok_or_else(|| invalid("unknown storage policy kind"))?;
    let workspace_root = root.join(r.read_str()?);
    let jobs = usize::try_from(r.read_u64()?)
        .ok()
        .filter(|limit| *limit > 0)
        .ok_or_else(|| invalid("invalid subscriber job limit"))?;
    let mut args = Vec::new();
    while !r.is_empty() {
        args.push(r.read_str()?.to_owned());
    }
    let key = CoordinatorKey {
        snapshot,
        config_id,
        requested_outputs_hash,
        trust: trust.clone(),
        check_only,
    };
    let request = CliRequest {
        command: if check_only {
            CliCommand::Check
        } else {
            CliCommand::Build
        },
        workspace_root,
        args,
        trust,
    };
    Ok(Incoming {
        key,
        request,
        requested_kind,
        jobs,
    })
}

struct ActiveJob<'a> {
    jobs: &'a Jobs,
    key: &'a CoordinatorKey,
    job: &'a Arc<Job>,
}

impl ActiveJob<'_> {
    fn execute(self, request: &CliRequest, options: &Options<'_>) {
        let mut messages = Vec::new();
        let mut diagnostics = String::new();
        let mut machine = String::new();
        let result = dag::execute_shared(
            request,
            options,
            self.job.policy.clone(),
            (&mut messages, &mut diagnostics, &mut machine),
        )
        .map(|outcome| Completed {
            outcome,
            messages,
            diagnostics,
            machine,
        });
        let _ = self.job.completion.set(result);
    }
}

impl Drop for ActiveJob<'_> {
    fn drop(&mut self) {
        let _ = self
            .job
            .completion
            .get_or_init(|| Err(CrabinaryError::Cancelled));
        if let Ok(mut active) = self.jobs.lock()
            && active
                .get(self.key)
                .is_some_and(|entry| Arc::ptr_eq(&entry.job, self.job))
        {
            active.remove(self.key);
        }
    }
}

fn wait_for_job<'a>(mut stream: &UnixStream, job: &'a Job) -> Result<Option<&'a Completion>> {
    stream
        .set_read_timeout(Some(Duration::from_millis(10)))
        .map_err(io)?;
    loop {
        if let Some(result) = job.completion.get() {
            return Ok(Some(result));
        }
        match stream.read(&mut [0]) {
            Ok(0) => return Ok(None),
            Ok(_) => return Err(invalid("unexpected subscriber data")),
            Err(err) if timeout_kind(&err) || err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(io(err)),
        }
    }
}

struct JoinMeasurement {
    request_id: u64,
    start: Instant,
    cpu: Duration,
}

impl JoinMeasurement {
    fn start(request_id: u64) -> Result<Self> {
        Ok(Self {
            request_id,
            start: Instant::now(),
            cpu: dag::thread_cpu_time()?,
        })
    }

    fn finish(self, unit_id: UnitId) -> Result<WorkExplanationRecord> {
        Ok(WorkExplanationRecord {
            request_id: self.request_id,
            unit_id,
            stage: "coordinator".into(),
            first_changed_input: None,
            change_path: Vec::new(),
            decision: ReuseDecision::SharedActiveTask,
            fallback: None,
            cpu_time: dag::thread_cpu_time()?.saturating_sub(self.cpu),
            elapsed_time: self.start.elapsed(),
            additional_bytes: 0,
        })
    }
}

struct SubscriberReport<'a> {
    format: &'a str,
    join: Option<JoinMeasurement>,
}

const RESULT: u8 = 1;
const MESSAGE: u8 = 2;
const OUTPUT: u8 = 3;
const RESPONSE_HEADER: usize = 1 + size_of::<u32>();
const EDITOR_OUTPUT_LIMIT: usize =
    DEFAULT_MAX_FRAME_BYTES - (1 + size_of::<i32>() + size_of::<u32>() + size_of::<u32>());

fn send_chunks(writer: &mut Transfer<'_>, tag: u8, bytes: &[u8]) -> Result<()> {
    for chunk in bytes.chunks(64 * 1024) {
        writer.write_all(&[tag]).map_err(io)?;
        write_frame(writer, chunk)?;
    }
    Ok(())
}

fn send_result(
    stream: &UnixStream,
    result: &Completion,
    report: SubscriberReport<'_>,
    buf: &mut Vec<u8>,
) -> Result<()> {
    let mut writer = Transfer::for_result(stream);
    let mut w = WireWriter::clear(buf);
    w.write_bool(result.is_ok());
    match result {
        Ok(completed) => {
            let outcome = &completed.outcome;
            w.write_i32(outcome.exit_code);
            let output = if super::is_json_format(report.format) {
                &completed.machine
            } else {
                &completed.diagnostics
            };
            let mut records = Vec::new();
            {
                let mut records_writer = WireWriter::new(&mut records);
                if let Some(join) = report.join
                    && let Some(record) = outcome.explanations.last()
                {
                    join.finish(record.unit_id)?.encode(&mut records_writer)?;
                }
                for record in &outcome.explanations {
                    record.encode(&mut records_writer)?;
                }
            }
            let prefix = 1 + size_of::<i32>() + size_of::<u32>();
            let chunk_output =
                prefix + output.len() + size_of::<u32>() + records.len() > DEFAULT_MAX_FRAME_BYTES;
            let inline_output = if chunk_output { 0 } else { output.len() };
            let chunk_messages = prefix
                + inline_output
                + size_of::<u32>()
                + completed.messages.len()
                + records.len()
                > DEFAULT_MAX_FRAME_BYTES;
            if chunk_output {
                w.write_str("")?;
                send_chunks(&mut writer, OUTPUT, output.as_bytes())?;
            } else {
                w.write_str(output)?;
            }
            if chunk_messages {
                send_chunks(&mut writer, MESSAGE, &completed.messages)?;
                w.write_bytes(&[])?;
            } else {
                w.write_bytes(&completed.messages)?;
            }
            buf.extend_from_slice(&records);
        }
        Err(err) => w.write_str(&err.to_string())?,
    }
    if buf.len() > DEFAULT_MAX_FRAME_BYTES {
        let mut w = WireWriter::clear(buf);
        w.write_bool(false);
        w.write_str("coordinator result exceeds the frame limit")?;
    }
    writer.write_all(&[RESULT]).map_err(io)?;
    write_frame(&mut writer, buf)
}

struct Coordinator<'a> {
    root: &'a Path,
    jobs: Jobs,
    connected: AtomicBool,
}

impl Coordinator<'_> {
    fn unsubscribe(&self, key: &CoordinatorKey, job: &Arc<Job>) -> Result<()> {
        let mut active = self
            .jobs
            .lock()
            .map_err(|_| invalid("coordinator lock poisoned"))?;
        if let Some(entry) = active.get_mut(key)
            && Arc::ptr_eq(&entry.job, job)
        {
            entry.subscribers -= 1;
            if entry.subscribers == 0 {
                entry.last_departure = Instant::now();
            }
        }
        Ok(())
    }

    fn expire_orphans(&self) -> Result<()> {
        let mut active = self
            .jobs
            .lock()
            .map_err(|_| invalid("coordinator lock poisoned"))?;
        active.retain(|_, entry| {
            if entry.subscribers > 0 || entry.last_departure.elapsed() < ORPHAN_GRACE {
                return true;
            }
            entry.job.cancelled.store(true, Ordering::Release);
            false
        });
        Ok(())
    }

    fn serve(&self, stream: &UnixStream, id: u64) -> Result<()> {
        let mut buf = Vec::new();
        let Some(frame) = read_frame(
            &mut Transfer::new(stream),
            &mut buf,
            DEFAULT_MAX_FRAME_BYTES,
        )?
        else {
            return Ok(());
        };
        self.connected.store(true, Ordering::Release);
        let incoming = decode_request(self.root, frame)?;
        let request = &incoming.request;
        let key = &incoming.key;
        let mut options = Options::parse(request)?;
        if options.root != self.root || options.key(request)? != *key {
            return Err(invalid("stale or mismatched coordinator key"));
        }
        let limit = incoming
            .jobs
            .min(thread::available_parallelism().map_or(1, usize::from));
        let registration = PermitPool::host(limit)?;
        let (job, shared) = join_or_admit(&self.jobs, request, key, incoming.requested_kind)?;
        let format = options.format;
        let respond = || {
            let join = shared.then(|| JoinMeasurement::start(id));
            let mut w = WireWriter::clear(&mut buf);
            w.write_u64(id);
            key.requested_outputs_hash.encode(&mut w);
            let result = Transfer::new(stream)
                .write_all(&buf)
                .map_err(io)
                .and_then(|()| wait_for_job(stream, &job));
            drop(registration);
            self.unsubscribe(key, &job)?;
            match result? {
                Some(result) => {
                    let report = SubscriberReport {
                        format,
                        join: join.transpose()?,
                    };
                    send_result(stream, result, report, &mut buf)
                }
                None => Ok(()),
            }
        };
        if shared {
            return respond();
        }
        options.cancellation = Some(&job.cancelled);
        thread::scope(|scope| {
            let active = ActiveJob {
                jobs: &self.jobs,
                key,
                job: &job,
            };
            thread::Builder::new()
                .spawn_scoped(scope, move || active.execute(request, &options))
                .map_err(io)?;
            respond()
        })
    }
}

pub(super) const MAX_WORKERS: usize = 32;
const CLIENT_STARTUP_GRACE: Duration = Duration::from_secs(30);
const IDLE_AFTER_CLIENTS: Duration = Duration::from_millis(200);
const ORPHAN_GRACE: Duration = Duration::from_secs(2);

fn idle_expired(connected: bool, idle: Instant) -> bool {
    idle.elapsed()
        >= if connected {
            IDLE_AFTER_CLIENTS
        } else {
            CLIENT_STARTUP_GRACE
        }
}

/// Runs a transient, user-private coordinator until all subscriber jobs have ended.
///
/// # Errors
/// Reports startup, socket, lock or shutdown failures.
pub fn run_coordinator(workspace_root: &Path) -> Result<()> {
    let endpoint = Endpoint::new(workspace_root)?;
    let lock = match claim_lock(&endpoint)? {
        LockClaim::Leader(lock) => lock,
        LockClaim::Existing => return std::io::stdout().write_all(b"\n").map_err(io),
    };
    if !path_matches(&lock, &endpoint.lock)? {
        return Err(invalid("coordinator lock replaced before bind"));
    }
    let listener = UnixListener::bind(&endpoint.socket).map_err(io)?;
    listener.set_nonblocking(true).map_err(io)?;
    let bound = fs::symlink_metadata(&endpoint.socket).map_err(io)?;
    let _cleanup = EndpointCleanup {
        socket: endpoint.socket.clone(),
        socket_id: (bound.dev(), bound.ino()),
        lock: endpoint.lock.clone(),
        lock_file: lock,
    };
    std::io::stdout().write_all(b"\n").map_err(io)?;
    let coordinator = Coordinator {
        root: workspace_root,
        jobs: Jobs::default(),
        connected: AtomicBool::new(false),
    };
    thread::scope(|scope| {
        let mut workers = Vec::with_capacity(MAX_WORKERS);
        let mut next = u64::from(std::process::id()) << 32;
        let mut idle = Instant::now();
        let mut draining = false;
        let coordinator = &coordinator;
        loop {
            workers
                .retain(|worker: &thread::ScopedJoinHandle<'_, Result<()>>| !worker.is_finished());
            if !workers.is_empty() {
                coordinator.expire_orphans()?;
            }
            match listener.accept() {
                Ok(_) if workers.len() == MAX_WORKERS => continue,
                Ok((stream, _)) => {
                    draining = false;
                    idle = Instant::now();
                    next += 1;
                    let id = next;
                    let worker = thread::Builder::new()
                        .spawn_scoped(scope, move || coordinator.serve(&stream, id))
                        .map_err(io)?;
                    workers.push(worker);
                    continue;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(io(err)),
            }
            if !workers.is_empty() {
                idle = Instant::now();
            } else if draining {
                return Ok(());
            } else if idle_expired(coordinator.connected.load(Ordering::Acquire), idle) {
                #[cfg(test)]
                run_idle_exit_hook();
                draining = true;
                continue;
            }
            thread::sleep(Duration::from_millis(5));
        }
    })
}

#[cfg(test)]
thread_local! {
    static WAIT_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    static IDLE_EXIT_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn run_wait_hook() {
    let hook = WAIT_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_idle_exit_hook() {
    let hook = IDLE_EXIT_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
pub(super) fn install_wait_hook(hook: impl FnOnce() + 'static) {
    WAIT_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
pub(super) fn install_idle_exit_hook(hook: impl FnOnce() + 'static) {
    IDLE_EXIT_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
pub(super) fn test_hold_endpoint(
    socket: &Path,
    mut holder: UnixStream,
    release: &std::sync::mpsc::Receiver<()>,
) -> std::io::Result<()> {
    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
        release.recv_timeout(TRANSFER_TIMEOUT / 2)
    {
        holder = UnixStream::connect(socket)?;
    }
    drop(holder);
    Ok(())
}

#[cfg(test)]
pub(super) fn test_endpoint_paths(root: &Path) -> Result<(PathBuf, PathBuf)> {
    let endpoint = Endpoint::new(root)?;
    Ok((endpoint.socket, endpoint.lock))
}

#[cfg(test)]
pub(super) fn test_claim_lock(root: &Path) -> Result<bool> {
    let endpoint = Endpoint::new(root)?;
    Ok(matches!(claim_lock(&endpoint)?, LockClaim::Leader(_)))
}
