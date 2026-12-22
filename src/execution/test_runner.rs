use super::dag::{Build, Products, allocated_bytes};
use super::{CliOutcome, Result, invalid, io};
use crate::adapter::{ReuseDecision, WorkExplanationRecord};
use crate::measurement::{CpuTime, self_cpu_time};
use crate::plan::{
    PlanCommand, PlannedUnit, TomlArena, TomlDoc, TomlLimits, TomlNode, TomlValueKind, UnitMode,
};
use std::{
    env,
    ffi::OsStr,
    ffi::OsString,
    fs,
    io::{ErrorKind, Read, Write},
    os::fd::{AsFd, AsRawFd},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, symlink},
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

fn rustdoc(build: &Build<'_>, unit: &PlannedUnit, products: &Products) -> Result<Command> {
    let inv = build.invocation(unit, products)?;
    let mut cmd = Command::new(env::var_os("RUSTDOC").unwrap_or_else(|| "rustdoc".into()));
    cmd.arg("--test")
        .arg(build.root.join(&unit.crate_root))
        .arg("--crate-name")
        .arg(&inv.name)
        .args(inv.args)
        .envs(inv.env);
    for pair in inv.externs.as_chunks::<2>().0 {
        cmd.arg("--extern").arg(format!("{}={}", pair[0], pair[1]));
    }
    for arg in &build.plan.test_args {
        cmd.arg(format!("--test-args={arg}"));
    }
    for arg in rustdoc_flags(build, &unit.triple)? {
        cmd.arg(arg);
    }
    Ok(cmd)
}

fn rustdoc_flags(build: &Build<'_>, triple: &str) -> Result<Vec<String>> {
    if let Ok(encoded) = env::var("CARGO_ENCODED_RUSTDOCFLAGS") {
        if encoded.is_empty() {
            return Ok(Vec::new());
        }
        return Ok(encoded.split('\u{1f}').map(str::to_owned).collect());
    }
    if let Ok(plain) = env::var("RUSTDOCFLAGS") {
        return Ok(plain.split_whitespace().map(str::to_owned).collect());
    }
    Ok(config_rustdocflags(build, triple)?.unwrap_or_default())
}

fn config_rustdocflags(build: &Build<'_>, triple: &str) -> Result<Option<Vec<String>>> {
    let mut target_flags = None;
    let mut build_flags = None;
    for (path, text) in &build.options.configs {
        let path = Path::new(path);
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
            .map_err(|err| invalid(format!("{}: {err}", path.display())))?;
        let root = doc.root();
        let target_node = root
            .get("target")
            .and_then(|targets| targets.children().find(|target| target.key() == triple))
            .and_then(|target| target.get("rustdocflags"));
        if let Some(node) = target_node {
            target_flags = Some(parse_flag_node(path, node)?);
        }
        if let Some(build_node) = root.get("build")
            && let Some(node) = build_node.get("rustdocflags")
        {
            build_flags = Some(parse_flag_node(path, node)?);
        }
    }
    Ok(target_flags.or(build_flags))
}

fn parse_flag_node(path: &Path, node: TomlNode<'_>) -> Result<Vec<String>> {
    let context = format!("rustdocflags in {}", path.display());
    let mut scratch = String::new();
    if node.kind() == TomlValueKind::String {
        let text = node
            .as_str(&mut scratch)
            .map_err(|err| invalid(format!("{context}: {err}")))?;
        return Ok(text.split_whitespace().map(str::to_owned).collect());
    }
    if node.is_array() {
        let mut parts = Vec::with_capacity(node.len());
        for child in node.children() {
            let text = child
                .as_str(&mut scratch)
                .map_err(|err| invalid(format!("{context}: {err}")))?;
            parts.push(text.to_owned());
        }
        return Ok(parts);
    }
    Err(invalid(format!(
        "{context} must be a string or array of strings"
    )))
}

fn runner_env_key(triple: &str) -> String {
    format!(
        "CARGO_TARGET_{}_RUNNER",
        triple.replace(['-', '.'], "_").to_ascii_uppercase()
    )
}

fn runner_program(context: &str, base: &Path, program: Option<&str>) -> Result<Command> {
    let Some(program) = program.filter(|name| !name.is_empty()) else {
        return Err(invalid(format!("{context} does not name a test runner")));
    };
    if program.contains('/') && Path::new(program).is_relative() {
        Ok(Command::new(base.join(program)))
    } else {
        Ok(Command::new(program))
    }
}

fn runner_command(context: &str, base: &Path, text: &str) -> Result<Command> {
    let mut parts = text.split_whitespace();
    let mut cmd = runner_program(context, base, parts.next())?;
    cmd.args(parts);
    Ok(cmd)
}

fn parse_runner_node(path: &Path, node: TomlNode<'_>) -> Result<Command> {
    let context = format!("target runner in {}", path.display());
    let dir = path
        .parent()
        .ok_or_else(|| invalid("missing config directory"))?;
    let base = dir.parent().unwrap_or(dir);
    let mut scratch = String::new();
    if node.kind() == TomlValueKind::String {
        let text = node
            .as_str(&mut scratch)
            .map_err(|err| invalid(format!("{context}: {err}")))?;
        return runner_command(&context, base, text);
    }
    if !node.is_array() {
        return Err(invalid(format!(
            "{context} must be a string or array of strings"
        )));
    }
    let mut parts = node.children();
    let program = parts
        .next()
        .map(|part| part.as_str(&mut scratch))
        .transpose()
        .map_err(|err| invalid(format!("{context}: {err}")))?;
    let mut cmd = runner_program(&context, base, program)?;
    for part in parts {
        cmd.arg(
            part.as_str(&mut scratch)
                .map_err(|err| invalid(format!("{context}: {err}")))?,
        );
    }
    Ok(cmd)
}

fn config_runner(build: &Build<'_>, triple: &str) -> Result<Option<Command>> {
    let mut facts = None;
    let mut selected = None;
    let mut runner = Ok(None);
    for (path, text) in build.options.configs.iter().rev() {
        let path = Path::new(path);
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
            .map_err(|err| invalid(format!("{}: {err}", path.display())))?;
        let Some(targets) = doc.root().get("target") else {
            continue;
        };
        for target in targets.children() {
            let Some(node) = target.get("runner") else {
                continue;
            };
            let key = target.key();
            if key == triple {
                return parse_runner_node(path, node).map(Some);
            }
            if runner.is_err() || !key.starts_with("cfg(") || selected.as_deref() == Some(key) {
                continue;
            }
            let cfg = facts.get_or_insert_with(|| build.cfg.lines().collect::<Vec<_>>());
            runner = match crate::plan::matches_platform(key, triple, cfg) {
                Ok(false) => continue,
                Ok(true) if selected.is_some() => {
                    Err(invalid(format!("multiple matching runners for {triple}")))
                }
                Ok(true) => {
                    selected = Some(key.to_owned());
                    parse_runner_node(path, node).map(Some)
                }
                Err(error) => Err(error),
            };
        }
    }
    runner
}

fn resolve_runner(build: &Build<'_>, triple: &str) -> Result<Option<Command>> {
    let key = runner_env_key(triple);
    if let Some(value) = env::var_os(&key) {
        let text = value
            .into_string()
            .map_err(|_| invalid(format!("{key} is not valid UTF-8")))?;
        return runner_command(&key, &build.options.invocation, &text).map(Some);
    }
    if let Some(value) = build.config_env.get(&key) {
        return runner_command(&key, &build.options.invocation, value).map(Some);
    }
    config_runner(build, triple)
}

enum OwnedEntry {
    Link {
        name: OsString,
        target: PathBuf,
    },
    File {
        name: OsString,
        identity: (u64, u64),
    },
}

pub(super) struct RunnerPath {
    launch: Launch,
    executable: PathBuf,
    directory: fs::File,
    owned: Vec<OwnedEntry>,
    parent_pin: Option<fs::File>,
}

pub(super) struct PreparedRunner {
    command: Command,
    view: RunnerPath,
}

#[derive(Clone, Copy)]
enum Launch {
    Direct,
    Wrapped,
}

fn create_view_directory(base: &Path, base_name: &str) -> std::io::Result<(PathBuf, fs::File)> {
    let mut dir = base.join(base_name);
    for attempt in std::iter::once(0).chain(1..=64) {
        if attempt > 0 {
            dir = base.join(format!("{base_name}-{attempt}"));
        }
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => break,
            Err(error) if error.kind() == ErrorKind::AlreadyExists && attempt < 64 => {}
            Err(error) => return Err(error),
        }
    }
    match fs::File::open(&dir) {
        Ok(directory) => Ok((dir, directory)),
        Err(error) => {
            let _ = fs::remove_dir(&dir);
            Err(error)
        }
    }
}

impl RunnerPath {
    fn held_dir(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()))
    }

    fn new(path: &Path, file: &fs::File, request: u64, launch: Launch) -> Result<Self> {
        let name = path
            .file_name()
            .ok_or_else(|| invalid("missing executable name"))?;
        let parent = path
            .parent()
            .ok_or_else(|| invalid("missing output directory"))?;
        let pid = std::process::id();
        let fd = file.as_raw_fd();
        let base_name = format!(".crabinary-run-{pid}-{request}-{fd}");
        let temporary = env::temp_dir();
        let view_base = match launch {
            Launch::Direct => temporary.as_path(),
            Launch::Wrapped => parent
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or(parent),
        };
        let (dir, directory) = match create_view_directory(view_base, &base_name) {
            Err(error) if error.kind() == ErrorKind::NotFound && view_base != temporary => {
                create_view_directory(&temporary, &base_name).map_err(io)?
            }
            result => result.map_err(io)?,
        };
        let target = match launch {
            Launch::Direct => PathBuf::from(format!("/proc/self/fd/{fd}")),
            Launch::Wrapped => PathBuf::from(format!("/proc/{pid}/fd/{fd}")),
        };
        let mut view = Self {
            launch,
            executable: dir.join(name),
            directory,
            owned: Vec::new(),
            parent_pin: None,
        };
        let base = view.held_dir();
        symlink(&target, base.join(name)).map_err(io)?;
        view.owned.push(OwnedEntry::Link {
            name: name.to_owned(),
            target,
        });
        if matches!(launch, Launch::Wrapped) {
            view.populate(parent, name, &base)?;
        }
        Ok(view)
    }

    fn populate(&mut self, parent: &Path, name: &OsStr, base: &Path) -> Result<()> {
        let view_dir = self
            .executable
            .parent()
            .ok_or_else(|| invalid("missing runner view directory"))?
            .to_path_buf();
        let own_dir_name = view_dir
            .file_name()
            .ok_or_else(|| invalid("missing runner view directory"))?
            .to_owned();
        let entries = match fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io(error)),
        };
        for entry in entries {
            let sibling = entry.map_err(io)?.file_name();
            if sibling.as_os_str() == name || sibling == own_dir_name {
                continue;
            }
            self.populate_sibling(parent, &view_dir, base, &sibling)?;
        }
        Ok(())
    }

    fn populate_sibling(
        &mut self,
        parent: &Path,
        view_dir: &Path,
        base: &Path,
        sibling: &OsStr,
    ) -> Result<()> {
        let source = parent.join(sibling);
        let metadata = match fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io(error)),
        };
        let destination = base.join(sibling);
        if metadata.is_file() {
            match fs::hard_link(&source, &destination) {
                Ok(()) => {
                    self.owned.push(OwnedEntry::File {
                        name: sibling.to_owned(),
                        identity: (metadata.dev(), metadata.ino()),
                    });
                    return Ok(());
                }
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                Err(_) => {}
            }
        } else if metadata.file_type().is_symlink() {
            let link = fs::read_link(&source).map_err(io)?;
            let target = mapped_link_target(parent, view_dir, &link);
            symlink(&target, &destination).map_err(io)?;
            self.owned.push(OwnedEntry::Link {
                name: sibling.to_owned(),
                target,
            });
            return Ok(());
        }
        let target = self.parent_link_target(parent, sibling)?;
        symlink(&target, &destination).map_err(io)?;
        self.owned.push(OwnedEntry::Link {
            name: sibling.to_owned(),
            target,
        });
        Ok(())
    }

    fn parent_link_target(&mut self, parent: &Path, sibling: &OsStr) -> Result<PathBuf> {
        if self.parent_pin.is_none() {
            match fs::File::open(parent) {
                Ok(file) => self.parent_pin = Some(file),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    return Ok(parent.join(sibling));
                }
                Err(error) => return Err(io(error)),
            }
        }
        let file = self
            .parent_pin
            .as_ref()
            .ok_or_else(|| invalid("missing parent pin"))?;
        Ok(PathBuf::from(format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            file.as_raw_fd()
        ))
        .join(sibling))
    }
}

fn mapped_link_target(parent: &Path, view_dir: &Path, link: &Path) -> PathBuf {
    if !link.is_absolute() {
        return link.to_path_buf();
    }
    match link.strip_prefix(parent) {
        Ok(relative) if relative.as_os_str().is_empty() => view_dir.to_path_buf(),
        Ok(relative) => view_dir.join(relative),
        Err(_) => link.to_path_buf(),
    }
}

impl Drop for RunnerPath {
    fn drop(&mut self) {
        let Some(dir) = self.executable.parent() else {
            return;
        };
        let base = self.held_dir();
        for owned in &self.owned {
            match owned {
                OwnedEntry::Link { name, target } => {
                    let entry = base.join(name);
                    if fs::symlink_metadata(&entry)
                        .is_ok_and(|metadata| metadata.file_type().is_symlink())
                        && fs::read_link(&entry).is_ok_and(|current| current == *target)
                    {
                        let _ = fs::remove_file(&entry);
                    }
                }
                OwnedEntry::File { name, identity } => {
                    let entry = base.join(name);
                    if fs::symlink_metadata(&entry).is_ok_and(|metadata| {
                        metadata.is_file() && (metadata.dev(), metadata.ino()) == *identity
                    }) {
                        let _ = fs::remove_file(&entry);
                    }
                }
            }
        }
        if let (Ok(held), Ok(current)) = (self.directory.metadata(), dir.symlink_metadata())
            && (held.dev(), held.ino()) == (current.dev(), current.ino())
        {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// The child can run before spawn returns. Keep the selected file and its
/// basename stable without reacquiring an output lock across that boundary.
fn direct_command(path: &Path, file: &fs::File, request: u64) -> Result<PreparedRunner> {
    let view = RunnerPath::new(path, file, request, Launch::Direct)?;
    let name = path
        .file_name()
        .ok_or_else(|| invalid("missing executable name"))?;
    let mut command = Command::new(view.held_dir().join(name));
    command.arg0(path);
    Ok(PreparedRunner { command, view })
}

const MAX_EVIDENCE_PREFIX: usize = 8192;
const MAX_EVIDENCE_NAMES_BYTES: usize = 64 * 1024;
const TRUNCATED_EVIDENCE: &str = "test_evidence_truncated";

#[derive(Default)]
struct TestEvidence {
    names: Vec<String>,
    names_bytes: usize,
    truncated: bool,
    empty: Option<bool>,
    prefix: Vec<u8>,
    line: LineState,
}

enum PumpOutcome {
    Eof,
    Exited,
}

#[derive(Default)]
enum LineState {
    #[default]
    Gathering,
    Skipped,
    Overlong(Overlong),
}

struct Overlong {
    candidate: bool,
    separator: bool,
    tail: [u8; 5],
    tail_len: usize,
}

struct CompletionGuard<'a>(&'a AtomicBool);

impl Drop for CompletionGuard<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Overlong {
    fn new(prefix: &[u8]) -> Self {
        let mut overlong = Self {
            candidate: false,
            separator: false,
            tail: [0; 5],
            tail_len: 0,
        };
        let tail_len = prefix.len().min(5);
        overlong.tail[5 - tail_len..].copy_from_slice(&prefix[prefix.len() - tail_len..]);
        overlong.tail_len = tail_len;
        if let Some(rest) = prefix.strip_prefix(b"test ") {
            let separator = rest.windows(5).position(|window| window == b" ... ");
            let name = match separator {
                Some(position) => &rest[..position],
                None => rest,
            };
            overlong.separator = separator.is_some();
            overlong.candidate =
                !name.is_empty() && name.first() != Some(&b' ') && valid_fragment(prefix);
        }
        overlong
    }

    fn observe(&mut self, byte: u8) {
        if self.tail_len < 5 {
            self.tail[self.tail_len] = byte;
            self.tail_len += 1;
        } else {
            self.tail.rotate_left(1);
            self.tail[4] = byte;
        }
        if self.tail_len == 5 && self.tail == *b" ... " {
            self.separator = true;
        }
    }
}

fn valid_fragment(bytes: &[u8]) -> bool {
    if bytes
        .iter()
        .any(|&byte| (byte < 0x20 && byte != b'\r') || byte == 0x7F)
    {
        return false;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(error) => error.error_len().is_none(),
    }
}

impl TestEvidence {
    fn stream(
        child: &mut Child,
        mut pipe: ChildStdout,
        on_exit: impl FnOnce() + Send,
    ) -> std::io::Result<(ExitStatus, Self)> {
        let mut flags = rustix::fs::fcntl_getfl(pipe.as_fd()).map_err(std::io::Error::from)?;
        flags |= rustix::fs::OFlags::NONBLOCK;
        rustix::fs::fcntl_setfl(pipe.as_fd(), flags).map_err(std::io::Error::from)?;
        let mut stdout = std::io::stdout();
        let mut evidence = Self::default();
        let mut buffer = [0; 8192];
        let exited = AtomicBool::new(false);
        let aborted = AtomicBool::new(false);
        let waiter_exited = &exited;
        let waiter_aborted = &aborted;
        let status = std::thread::scope(|scope| {
            let handle = scope
                .spawn(move || Self::wait_child(child, on_exit, waiter_exited, waiter_aborted));
            let pumped = evidence.pump(&mut pipe, &mut stdout, &mut buffer, &exited);
            if pumped.is_err() {
                aborted.store(true, Ordering::Release);
            }
            match (pumped, handle.join()) {
                (Err(error), _) | (Ok(_), Ok(Err(error))) => Err(error),
                (Ok(_), Ok(Ok(status))) => Ok(status),
                (Ok(_), Err(_)) => Err(std::io::Error::other("child waiter panicked")),
            }
        })?;
        Ok((status, evidence))
    }

    fn wait_child(
        child: &mut Child,
        on_exit: impl FnOnce() + Send,
        exited: &AtomicBool,
        aborted: &AtomicBool,
    ) -> std::io::Result<ExitStatus> {
        let _completion = CompletionGuard(exited);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    on_exit();
                    return Ok(status);
                }
                Ok(None) => {
                    if aborted.load(Ordering::Acquire) {
                        let _ = child.kill();
                    }
                    std::thread::park_timeout(Duration::from_millis(1));
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn pump(
        &mut self,
        pipe: &mut ChildStdout,
        stdout: &mut std::io::Stdout,
        buffer: &mut [u8],
        exited: &AtomicBool,
    ) -> std::io::Result<PumpOutcome> {
        loop {
            if exited.load(Ordering::Acquire) {
                self.drain(pipe, stdout, buffer)?;
                return Ok(PumpOutcome::Exited);
            }
            match pipe.read(buffer) {
                Ok(0) => {
                    self.finish_line();
                    return Ok(PumpOutcome::Eof);
                }
                Ok(len) => self.forward(stdout, &buffer[..len])?,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    std::thread::park_timeout(Duration::from_millis(1));
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn forward(&mut self, stdout: &mut std::io::Stdout, chunk: &[u8]) -> std::io::Result<()> {
        stdout.write_all(chunk)?;
        stdout.flush()?;
        for &byte in chunk {
            self.observe(byte);
        }
        Ok(())
    }

    fn drain(
        &mut self,
        pipe: &mut ChildStdout,
        stdout: &mut std::io::Stdout,
        buffer: &mut [u8],
    ) -> std::io::Result<()> {
        let mut pending = usize::try_from(
            rustix::io::ioctl_fionread(pipe.as_fd()).map_err(std::io::Error::from)?,
        )
        .map_err(std::io::Error::other)?;
        while pending > 0 {
            let count = pending.min(buffer.len());
            match pipe.read(&mut buffer[..count]) {
                Ok(0) => break,
                Ok(len) => {
                    pending -= len;
                    self.forward(stdout, &buffer[..len])?;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        self.finish_line();
        Ok(())
    }

    fn observe(&mut self, byte: u8) {
        if byte == b'\n' {
            if self.prefix.last() == Some(&b'\r') {
                self.prefix.pop();
            }
            self.finish_line();
            return;
        }
        if matches!(self.line, LineState::Skipped) {
            return;
        }
        if let LineState::Overlong(overlong) = &mut self.line {
            overlong.observe(byte);
            return;
        }
        if self.prefix.len() >= MAX_EVIDENCE_PREFIX {
            let mut overlong = Overlong::new(&self.prefix);
            self.prefix.clear();
            overlong.observe(byte);
            self.line = LineState::Overlong(overlong);
            return;
        }
        self.prefix.push(byte);
        if !is_evidence_prefix(&self.prefix) {
            self.line = LineState::Skipped;
        }
    }

    fn finish_line(&mut self) {
        if matches!(
            &self.line,
            LineState::Overlong(overlong) if overlong.candidate && overlong.separator
        ) {
            self.truncated = true;
        }
        if matches!(self.line, LineState::Gathering) {
            if self.prefix.last() == Some(&b'\r') {
                self.prefix.pop();
            }
            if let Some(count) = banner_count(&self.prefix) {
                if count == 0 && self.empty != Some(false) {
                    self.empty = Some(true);
                } else if count != 0 {
                    self.empty = Some(false);
                }
            } else if let Some(range) = valid_test_name(&self.prefix) {
                let name_len = range.end - range.start;
                if self.names_bytes.saturating_add(name_len) > MAX_EVIDENCE_NAMES_BYTES {
                    self.truncated = true;
                } else {
                    self.names_bytes = self.names_bytes.saturating_add(name_len);
                    if let Ok(name) = std::str::from_utf8(&self.prefix[range]) {
                        self.names.push(name.to_owned());
                    }
                }
            }
        }
        self.prefix.clear();
        self.line = LineState::Gathering;
    }
}

fn is_evidence_prefix(prefix: &[u8]) -> bool {
    b"test ".starts_with(prefix) || prefix.starts_with(b"test ") || is_banner_prefix(prefix)
}

fn valid_test_name(line: &[u8]) -> Option<std::ops::Range<usize>> {
    let rest = line.strip_prefix(b"test ")?;
    let name_start = line.len() - rest.len();
    let separator = rest.windows(5).position(|window| window == b" ... ")?;
    let name = &rest[..separator];
    let status = &rest[separator + 5..];
    if name.is_empty() || name.first() == Some(&b' ') || name.last() == Some(&b' ') {
        return None;
    }
    if !(status == b"ok" || status == b"FAILED" || is_ignored_status(status)) {
        return None;
    }
    std::str::from_utf8(name).ok()?;
    Some(name_start..name_start + separator)
}

fn is_ignored_status(status: &[u8]) -> bool {
    if status == b"ignored" {
        return true;
    }
    for prefix in [b"ignored, ".as_slice(), b"ignored: ".as_slice()] {
        if let Some(reason) = status.strip_prefix(prefix)
            && reason.iter().any(|byte| !byte.is_ascii_whitespace())
        {
            return true;
        }
    }
    false
}

fn banner_count(line: &[u8]) -> Option<usize> {
    let line = match line.last() {
        Some(&b'\r') => &line[..line.len() - 1],
        _ => line,
    };
    let rest = line.strip_prefix(b"running ")?;
    let digits_end = rest.iter().position(|byte| !byte.is_ascii_digit())?;
    if digits_end == 0 || (digits_end > 1 && rest[0] == b'0') {
        return None;
    }
    let mut count = 0_usize;
    for &byte in &rest[..digits_end] {
        count = count
            .checked_mul(10)?
            .checked_add(usize::from(byte - b'0'))?;
    }
    let suffix: &[u8] = if count == 1 { b" test" } else { b" tests" };
    if &rest[digits_end..] == suffix {
        Some(count)
    } else {
        None
    }
}

fn is_banner_prefix(prefix: &[u8]) -> bool {
    if b"running ".starts_with(prefix) {
        return true;
    }
    let Some(rest) = prefix.strip_prefix(b"running ") else {
        return false;
    };
    let digits_end = rest
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 || digits_end > 20 || (digits_end > 1 && rest[0] == b'0') {
        return false;
    }
    let mut count = 0_usize;
    for &byte in &rest[..digits_end] {
        let Some(next) = count
            .checked_mul(10)
            .and_then(|value| value.checked_add(usize::from(byte - b'0')))
        else {
            return false;
        };
        count = next;
    }
    let suffix: &[u8] = if count == 1 { b" test" } else { b" tests" };
    suffix.starts_with(&rest[digits_end..])
}

fn is_cancellation(status: ExitStatus) -> bool {
    matches!(status.signal(), Some(1 | 2 | 3 | 15))
}

fn outcome_stage(unit: &PlannedUnit, status: ExitStatus, evidence: &TestEvidence) -> &'static str {
    let (passed, failed, cancelled) = match unit.mode {
        UnitMode::Normal => ("run", "run-failed", "run-cancelled"),
        UnitMode::DocTest => ("doctest", "doctest-failed", "doctest-cancelled"),
        UnitMode::Harness | UnitMode::CustomHarness => ("test", "test-failed", "test-cancelled"),
    };
    if is_cancellation(status) {
        cancelled
    } else if !status.success() {
        failed
    } else if unit.mode == UnitMode::CustomHarness {
        "test-custom-partial"
    } else if evidence.empty == Some(true) {
        "test-empty"
    } else {
        passed
    }
}

fn execution_bytes(build: &Build<'_>, unit: &PlannedUnit, invoked: Option<&Path>) -> Result<u64> {
    let manifest_dir = if unit.mode == UnitMode::Normal {
        None
    } else {
        Some(build.root.join(&unit.manifest_dir))
    };
    let manifest = manifest_dir.as_deref().unwrap_or(build.root);
    allocated_bytes(
        build.root,
        [
            build.invocation_dir.as_path(),
            manifest,
            invoked.unwrap_or(build.root),
            build.target.as_path(),
            build.options.build_dir(),
        ],
    )
}

struct Execution<'a> {
    unit: &'a PlannedUnit,
    start: Instant,
    cpu: CpuTime,
    invoked: Option<&'a Path>,
    before_bytes: u64,
}

impl<'a> Execution<'a> {
    fn start(build: &Build<'_>, unit: &'a PlannedUnit, invoked: Option<&'a Path>) -> Result<Self> {
        let before_bytes = execution_bytes(build, unit, invoked)?;
        Ok(Self {
            unit,
            start: Instant::now(),
            cpu: self_cpu_time()?,
            invoked,
            before_bytes,
        })
    }

    fn record(
        self,
        build: &Build<'_>,
        status: ExitStatus,
        evidence: TestEvidence,
    ) -> Result<WorkExplanationRecord> {
        let stage = outcome_stage(self.unit, status, &evidence);
        let mut record = build.record(self.unit, stage, ReuseDecision::RecomputedForced, None);
        let elapsed_time = self.start.elapsed();
        let cpu_time = self_cpu_time()?.saturating_since(self.cpu).total();
        let additional_bytes =
            execution_bytes(build, self.unit, self.invoked)?.saturating_sub(self.before_bytes);
        record.elapsed_time = elapsed_time;
        record.cpu_time = cpu_time;
        record.additional_bytes = additional_bytes;
        record.change_path.extend(evidence.names);
        if evidence.truncated {
            record.change_path.push(TRUNCATED_EVIDENCE.to_owned());
        }
        if let Some(code) = status.code() {
            record.change_path.push(format!("exit_code={code}"));
        } else if let Some(signal) = status.signal() {
            record.change_path.push(format!("signal={signal}"));
        }
        Ok(record)
    }
}

pub(super) fn prepare(build: &Build<'_>, products: &mut Products) -> Result<()> {
    if build.plan.command == PlanCommand::Test && build.plan.no_run {
        return Ok(());
    }
    for (index, &id) in build.plan.roots.iter().enumerate() {
        let unit = build.unit(id);
        let selected = match build.plan.command {
            PlanCommand::Run => index == 0,
            PlanCommand::Test => matches!(unit.mode, UnitMode::Harness | UnitMode::CustomHarness),
            _ => false,
        };
        if !selected {
            continue;
        }
        let Some(product) = products.get_mut(&id) else {
            continue;
        };
        if product.failed
            || product.pinned.is_none()
            || product.path.as_os_str().is_empty()
            || product.runner.is_some()
        {
            continue;
        }
        let Some(mut runner) = resolve_runner(build, &unit.triple)? else {
            continue;
        };
        let file = product
            .pinned
            .as_ref()
            .ok_or_else(|| invalid("missing executable pin"))?;
        let view = RunnerPath::new(&product.path, file, build.request_id, Launch::Wrapped)?;
        runner.arg(&view.executable);
        product.runner = Some(PreparedRunner {
            command: runner,
            view,
        });
    }
    Ok(())
}

fn execute(
    build: &Build<'_>,
    unit: &PlannedUnit,
    products: &mut Products,
    outcome: &mut CliOutcome,
) -> Result<ExitStatus> {
    let mut permit = build.permits.acquire()?;
    let mut view: Option<RunnerPath> = None;
    let mut invoked: Option<&Path> = None;
    let mut cmd = if unit.mode == UnitMode::DocTest {
        rustdoc(build, unit, products)?
    } else {
        let env = build.invocation(unit, products)?.env;
        let product = products
            .get_mut(&unit.unit_id)
            .ok_or_else(|| invalid("missing executable pin"))?;
        let file = product
            .pinned
            .as_ref()
            .ok_or_else(|| invalid("missing executable pin"))?;
        let prepared = match product.runner.take() {
            Some(runner) => runner,
            None => direct_command(&product.path, file, build.request_id)?,
        };
        let mut cmd = prepared.command;
        view = Some(prepared.view);
        invoked = Some(&product.path);
        cmd.envs(env);
        if unit.mode == UnitMode::Normal {
            cmd.args(&build.options.trailing);
        } else {
            cmd.args(&build.plan.test_args);
        }
        cmd
    };
    if unit.mode == UnitMode::Normal {
        cmd.current_dir(&build.invocation_dir);
    } else {
        cmd.current_dir(build.root.join(&unit.manifest_dir))
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
    }
    let execution = Execution::start(build, unit, invoked)?;
    let mut child = permit.spawn(&mut cmd)?;
    let view = view.filter(|v| matches!(v.launch, Launch::Wrapped));
    let mut slot = Some(permit);
    let result = match child.stdout.take() {
        Some(pipe) => TestEvidence::stream(&mut child, pipe, || drop(slot.take())),
        None => child.wait().map(|status| (status, TestEvidence::default())),
    };
    let (status, evidence) = match result {
        Ok((status, evidence)) => (status, evidence),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            drop(view);
            drop(slot);
            return Err(io(error));
        }
    };
    drop(view);
    drop(slot);
    outcome
        .explanations
        .push(execution.record(build, status, evidence)?);
    Ok(status)
}

#[derive(Clone, Copy)]
enum Phase {
    Tests,
    DocTests,
}

fn selected_for_phase(unit: &PlannedUnit, phase: Phase) -> bool {
    match unit.mode {
        UnitMode::Normal => false,
        UnitMode::DocTest => matches!(phase, Phase::DocTests),
        UnitMode::Harness | UnitMode::CustomHarness => matches!(phase, Phase::Tests),
    }
}

fn run_selected_tests(
    build: &Build<'_>,
    products: &mut Products,
    outcome: &mut CliOutcome,
) -> Result<()> {
    let plan = &build.plan;
    for phase in [Phase::Tests, Phase::DocTests] {
        for &id in &plan.roots {
            let unit = build.unit(id);
            if !selected_for_phase(unit, phase) {
                continue;
            }
            if execute(build, unit, products, outcome)?.success() {
                continue;
            }
            outcome.exit_code = 101;
            if !plan.no_fail_fast {
                return Ok(());
            }
        }
    }
    Ok(())
}

pub(super) fn finish(
    build: &Build<'_>,
    products: &mut Products,
    outcome: &mut CliOutcome,
) -> Result<()> {
    let plan = &build.plan;
    if plan.command == PlanCommand::Run {
        let id = plan
            .roots
            .first()
            .ok_or_else(|| invalid("missing run target"))?;
        let status = execute(build, build.unit(*id), products, outcome)?;
        outcome.exit_code = status.code().unwrap_or(101);
        return Ok(());
    }
    if plan.command != PlanCommand::Test {
        return Ok(());
    }
    for &id in &plan.roots {
        let unit = build.unit(id);
        if unit.mode != UnitMode::DocTest {
            outcome.explanations.push(build.record(
                unit,
                "test-built",
                ReuseDecision::RecomputedForced,
                None,
            ));
        }
    }
    if plan.no_run {
        return Ok(());
    }
    run_selected_tests(build, products, outcome)
}

#[cfg(test)]
mod tests {
    use super::Launch;
    use crate::execution::inputs::binary;
    use crate::lsp::{Json, parse_json};
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::path::Path;
    use std::{env, fs, process::Command};

    type Test = Result<(), Box<dyn std::error::Error>>;

    fn cli(root: &Path) -> super::Result<Command> {
        let cli = binary(false)?;
        let adapter = binary(true)?;
        let mut cmd = Command::new(&cli);
        cmd.current_dir(root.join("project"))
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", adapter)
            .env("CRABINARY_STORE_DIR", root.join("store"))
            .env_remove("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR");
        Ok(cmd)
    }

    #[test]
    fn workspace_runner_uses_config_base_but_runs_in_member_directory() -> Test {
        let root = env::temp_dir().join(format!("crabinary-runner-path-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let project = root.join("project");
        let member = project.join("member");
        fs::create_dir_all(member.join("src"))?;
        fs::create_dir(project.join(".cargo"))?;
        fs::create_dir(project.join("tools"))?;
        fs::create_dir(member.join("tools"))?;
        fs::write(
            project.join("Cargo.toml"),
            "[workspace]\nmembers=['member']\nresolver='3'\n",
        )?;
        fs::write(
            project.join("Cargo.lock"),
            "version=4\n[[package]]\nname='member'\nversion='0.1.0'\n",
        )?;
        fs::write(
            member.join("Cargo.toml"),
            "[package]\nname='member'\nversion='0.1.0'\nedition='2024'\n",
        )?;
        fs::write(member.join("src/lib.rs"), "#[test] fn probe() {}\n")?;
        symlink("/bin/sh", project.join("tools/run"))?;
        symlink("/bin/false", member.join("tools/run"))?;
        fs::write(
            member.join("wrap.sh"),
            "printf '%s' \"$1\" > witness\nshift\nexec \"$@\"\n",
        )?;
        for (runner, argument, cwd) in [
            ("'tools/run wrap.sh string'", "string", &project),
            ("['./tools/run','wrap.sh','one arg']", "one arg", &member),
        ] {
            fs::write(
                project.join(".cargo/config.toml"),
                format!("[target.x86_64-unknown-linux-gnu]\nrunner={runner}\n"),
            )?;
            let output = cli(&root)?
                .current_dir(cwd)
                .args(["test", "-p", "member", "--lib"])
                .output()?;
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert_eq!(fs::read_to_string(member.join("witness"))?, argument);
        }
        Ok(())
    }

    #[test]
    fn run_reports_each_exit_and_signal_without_changing_program_output() -> Test {
        let root = env::temp_dir().join(format!("crabinary-run-status-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let project = root.join("project");
        fs::create_dir_all(project.join("src"))?;
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )?;
        fs::write(
            project.join("Cargo.lock"),
            "version=4\n[[package]]\nname='probe'\nversion='0.1.0'\n",
        )?;
        fs::write(
            project.join("src/main.rs"),
            r#"fn main() {
                println!("program");
                if std::env::args().nth(1).as_deref() == Some("fail") {
                    std::process::exit(7);
                }
            }"#,
        )?;
        fs::write(
            project.join("term.sh"),
            "printf 'runner\\n'\nkill -TERM $$\n",
        )?;
        for (arg, code, stage, status, stdout) in [
            ("fail", 7, "run-failed", "exit_code=7", "program\n"),
            ("ok", 0, "run", "exit_code=0", "program\n"),
            ("term", 101, "run-cancelled", "signal=15", "runner\n"),
        ] {
            let report = root.join(arg);
            let mut cmd = cli(&root)?;
            if arg == "term" {
                cmd.env(
                    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
                    "/bin/sh term.sh",
                );
            }
            let output = cmd
                .args(["run", "--explain-file"])
                .arg(&report)
                .args(["--", arg])
                .output()?;
            assert_eq!(output.status.code(), Some(code), "{output:?}");
            assert_eq!(output.stdout, stdout.as_bytes());
            let records = fs::read_to_string(report)?
                .lines()
                .map(parse_json)
                .collect::<Result<Vec<_>, _>>()?;
            let mut runs = records.iter().filter(|record| {
                record
                    .get("stage")
                    .and_then(Json::as_str)
                    .is_some_and(|name| name.starts_with("run"))
            });
            let record = runs.next().ok_or("missing program execution")?;
            assert!(runs.next().is_none());
            assert_eq!(record.get("stage").and_then(Json::as_str), Some(stage));
            assert_eq!(
                record
                    .get("change_path")
                    .and_then(Json::as_array)
                    .and_then(|path| path.last())
                    .and_then(Json::as_str),
                Some(status)
            );
        }
        Ok(())
    }

    #[test]
    fn runner_failure_records_child_status_separately() -> Result<(), Box<dyn std::error::Error>> {
        let root = env::temp_dir().join(format!("crabinary-runner-status-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let project = root.join("project");
        fs::create_dir_all(project.join("src"))?;
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )?;
        fs::write(
            project.join("Cargo.lock"),
            "version=4\n[[package]]\nname='probe'\nversion='0.1.0'\n",
        )?;
        fs::write(project.join("src/lib.rs"), "#[test] fn probe() {}\n")?;
        fs::write(
            project.join("runner.sh"),
            "case \"$2\" in term) kill -TERM \"$$\";; *) exit \"$2\";; esac\n",
        )?;
        for (arg, stage, status) in [
            ("7", "test-failed", "exit_code=7"),
            ("8", "test-failed", "exit_code=8"),
            ("term", "test-cancelled", "signal=15"),
        ] {
            let report = root.join(arg);
            let output = cli(&root)?
                .env(
                    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
                    "/bin/sh runner.sh",
                )
                .args(["test", "--lib", "--explain-file"])
                .arg(&report)
                .args(["--", arg])
                .output()?;
            assert_eq!(output.status.code(), Some(101), "{output:?}");
            let records = fs::read_to_string(report)?
                .lines()
                .map(parse_json)
                .collect::<Result<Vec<_>, _>>()?;
            let record = records
                .iter()
                .find(|r| r.get("stage").and_then(Json::as_str) == Some(stage))
                .ok_or_else(|| {
                    format!("missing runner completion {stage} for argument {arg}: {output:?}")
                })?;
            let actual = record
                .get("change_path")
                .and_then(Json::as_array)
                .and_then(|path| path.last())
                .and_then(Json::as_str);
            assert_eq!(actual, Some(status));
        }
        Ok(())
    }

    #[test]
    fn direct_launch_keeps_the_selected_file_and_name_after_replacement() -> Test {
        let root = env::temp_dir().join(format!("crabinary-direct-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let bin = root.join("bin");
        fs::create_dir(&bin)?;
        let path = bin.join("probe");
        symlink("/bin/sh", &path)?;
        fs::write(bin.join("unrelated"), b"data")?;
        let file = fs::File::open(&path)?;
        let mut launch = super::direct_command(&path, &file, 1)?;
        let dir = launch.view.executable.parent().ok_or("no view")?.to_owned();
        assert_eq!(dir.parent(), Some(env::temp_dir().as_path()));
        assert!(!dir.starts_with(&root));
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        fs::remove_file(&path)?;
        symlink("/bin/false", &path)?;
        let script = r#"read -r name < /proc/self/comm && printf '%s\n%s' "$name" "$0""#;
        let output = launch.command.args(["-c", script]).output()?;
        assert!(output.status.success(), "{output:?}");
        let expected = format!("probe\n{}", path.display());
        assert_eq!(output.stdout, expected.as_bytes());
        drop(launch);
        assert!(!dir.try_exists()?);
        Ok(())
    }

    #[test]
    fn runner_path_retries_view_name_and_exposes_prefix_siblings() -> Test {
        use std::os::fd::AsRawFd;

        let root = env::temp_dir().join(format!("crabinary-runnerpath-a-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let exe = root.join("probe");
        fs::write(&exe, "probe")?;
        fs::write(root.join("data.bin"), "data")?;
        fs::write(root.join(".crabinary-run-keep"), "keep")?;
        let file = fs::File::open(&exe)?;
        let expected = std::path::PathBuf::from(format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            file.as_raw_fd()
        ));
        let first = super::RunnerPath::new(&exe, &file, 7, Launch::Wrapped)?;
        let second = super::RunnerPath::new(&exe, &file, 7, Launch::Wrapped)?;
        assert_eq!(fs::read_link(&first.executable)?, expected);
        assert_eq!(fs::read_link(&second.executable)?, expected);
        let first_dir = first
            .executable
            .parent()
            .ok_or("missing runner view directory")?
            .to_path_buf();
        let second_dir = second
            .executable
            .parent()
            .ok_or("missing runner view directory")?
            .to_path_buf();
        assert_eq!(
            fs::read_to_string(first_dir.join(".crabinary-run-keep"))?,
            "keep"
        );
        assert_eq!(fs::read_to_string(second_dir.join("data.bin"))?, "data");
        let second_own_name = second_dir
            .file_name()
            .ok_or("missing runner view name")?
            .to_owned();
        assert!(fs::symlink_metadata(second_dir.join(&second_own_name)).is_err());
        assert!(!second_dir.join(&second_own_name).exists());
        let first_executable = first.executable.clone();
        let second_executable = second.executable.clone();
        drop(first);
        assert!(!first_executable.exists());
        assert!(second_executable.exists());
        drop(second);
        assert!(!second_executable.exists());
        Ok(())
    }

    #[test]
    fn runner_path_drop_preserves_runner_created_entries() -> Test {
        let root = env::temp_dir().join(format!("crabinary-runnerpath-b-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let exe = root.join("probe");
        fs::write(&exe, "probe")?;
        fs::write(root.join("data.bin"), "data")?;
        let file = fs::File::open(&exe)?;
        let view = super::RunnerPath::new(&exe, &file, 7, Launch::Wrapped)?;
        let dir = view
            .executable
            .parent()
            .ok_or("missing runner view directory")?
            .to_path_buf();
        symlink("../data.bin", dir.join("runner-link"))?;
        fs::write(dir.join("runner-file"), "runner-created")?;
        fs::remove_file(dir.join("data.bin"))?;
        fs::write(dir.join("data.bin"), "replaced")?;
        drop(view);
        let runner_link = dir.join("runner-link");
        assert!(fs::symlink_metadata(&runner_link)?.file_type().is_symlink());
        assert_eq!(
            fs::read_link(&runner_link)?,
            std::path::PathBuf::from("../data.bin")
        );
        assert_eq!(
            fs::read_to_string(dir.join("runner-file"))?,
            "runner-created"
        );
        assert_eq!(fs::read_to_string(dir.join("data.bin"))?, "replaced");
        Ok(())
    }

    #[test]
    fn binary_test_candidate_without_newline_keeps_retained_evidence_bounded() {
        let mut retained = Vec::new();
        let mut evidence = super::TestEvidence::default();
        for size in [256 * 1024, 1024 * 1024] {
            evidence = super::TestEvidence::default();
            for &byte in b"test " {
                evidence.observe(byte);
            }
            for _ in 0..size {
                evidence.observe(u8::MAX);
            }
            retained.push(
                evidence.prefix.len() + evidence.names.iter().map(String::len).sum::<usize>(),
            );
        }
        assert_eq!(retained[0], retained[1], "retained evidence: {retained:?}");
        for &byte in b"\nrunning 1 test\ntest probe::kept ... ok\n" {
            evidence.observe(byte);
        }
        assert_eq!(evidence.names, ["probe::kept"]);
        assert_eq!(evidence.empty, Some(false));
    }

    #[test]
    fn test_evidence_ignores_incomplete_or_invalid_libtest_status() {
        let mut evidence = super::TestEvidence::default();
        for &byte in b"test ghost ... pending\ntest ghost ... \n" {
            evidence.observe(byte);
        }
        for &byte in b"test ghost ... " {
            evidence.observe(byte);
        }
        evidence.finish_line();
        assert!(evidence.names.is_empty(), "names: {:?}", evidence.names);
        for &byte in b"test probe::passed ... ok\ntest probe::failed ... FAILED\ntest probe::ignored ... ignored\n" {
            evidence.observe(byte);
        }
        assert_eq!(
            evidence.names,
            ["probe::passed", "probe::failed", "probe::ignored"]
        );
    }

    #[test]
    fn test_evidence_aggregate_names_stay_bounded_across_many_complete_lines() {
        let mut retained = Vec::new();
        let mut evidence = super::TestEvidence::default();
        for count in [8192_usize, 16384] {
            evidence = super::TestEvidence::default();
            let banner = format!("running {count} tests\n");
            for &byte in banner.as_bytes() {
                evidence.observe(byte);
            }
            for index in 0..count {
                let line = format!("test probe::case{index:05} ... ok\n");
                for &byte in line.as_bytes() {
                    evidence.observe(byte);
                }
            }
            assert!(
                !evidence.names.is_empty(),
                "all valid names dropped after {count} complete lines"
            );
            assert!(
                evidence
                    .names
                    .iter()
                    .all(|name| name.starts_with("probe::case")),
                "retained names outside the generated valid set after {count} complete lines"
            );
            assert_eq!(
                evidence.empty,
                Some(false),
                "nonempty-banner result lost after {count} complete lines"
            );
            retained.push(evidence.names.iter().map(String::len).sum::<usize>());
        }
        assert_eq!(retained[0], retained[1], "retained evidence: {retained:?}");
        for &byte in b"running 0 tests\n" {
            evidence.observe(byte);
        }
        assert_eq!(
            evidence.empty,
            Some(false),
            "preserved nonempty-banner result overwritten after overfull stream"
        );
        for &byte in b"test probe::after_overfull ... ok\n" {
            evidence.observe(byte);
        }
        assert!(
            !evidence.names.is_empty()
                && evidence
                    .names
                    .iter()
                    .all(|name| name.starts_with("probe::")),
            "valid names lost after overfull stream"
        );
        for &byte in b"running 1 test\n" {
            evidence.observe(byte);
        }
        assert_eq!(
            evidence.empty,
            Some(false),
            "nonempty-banner result lost after overfull stream"
        );
    }

    #[test]
    fn runner_path_with_many_siblings_keeps_fixture_fd_count_bounded() -> Test {
        let root =
            env::temp_dir().join(format!("crabinary-runnerpath-many-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let root = fs::canonicalize(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let fixture_fd_count =
            |fixture_root: &Path| -> std::result::Result<usize, Box<dyn std::error::Error>> {
                let mut count = 0_usize;
                for entry in fs::read_dir("/proc/self/fd")? {
                    let entry = entry?;
                    if let Ok(target) = fs::read_link(entry.path())
                        && target.starts_with(fixture_root)
                    {
                        count += 1;
                    }
                }
                Ok(count)
            };
        let mut measured = Vec::new();
        for (sibling_count, request) in [(32_usize, 17_u64), (256_usize, 18_u64)] {
            let parent = root.join(format!("presentation-{sibling_count}"));
            fs::create_dir(&parent)?;
            let exe = parent.join("probe");
            fs::write(&exe, "probe")?;
            for index in 0..sibling_count {
                fs::write(
                    parent.join(format!("sibling-{index:03}.txt")),
                    format!("data-{index}"),
                )?;
            }
            let file = fs::File::open(&exe)?;
            let before = fixture_fd_count(&root)?;
            let view = super::RunnerPath::new(&exe, &file, request, Launch::Wrapped)?;
            let after = fixture_fd_count(&root)?;
            measured.push((sibling_count, before, after));
            assert_eq!(fs::read_to_string(&view.executable)?, "probe");
            let view_dir = view
                .executable
                .parent()
                .ok_or("missing runner view directory")?
                .to_path_buf();
            for index in 0..sibling_count {
                assert_eq!(
                    fs::read_to_string(view_dir.join(format!("sibling-{index:03}.txt")))?,
                    format!("data-{index}")
                );
            }
        }
        assert!(
            measured
                .iter()
                .all(|&(_, before, after)| { after <= 128 && after.saturating_sub(before) <= 128 }),
            "measured fixture fd counts (siblings, before, after): {measured:?}"
        );
        Ok(())
    }

    #[test]
    fn runner_path_reaches_pinned_executable_after_parent_moves_before_view() -> Test {
        let root =
            env::temp_dir().join(format!("crabinary-runnerpath-moved-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let presentation = root.join("presentation");
        fs::create_dir(&presentation)?;
        let exe = presentation.join("probe");
        fs::write(&exe, "probe")?;
        fs::write(presentation.join("data.bin"), "data")?;
        let file = fs::File::open(&exe)?;
        let moved = root.join("moved");
        fs::rename(&presentation, &moved)?;
        let view = super::RunnerPath::new(&exe, &file, 13, Launch::Wrapped)?;
        assert_eq!(fs::read_to_string(&view.executable)?, "probe");
        Ok(())
    }

    #[test]
    fn overlong_valid_libtest_name_marks_truncated_and_keeps_following_evidence() {
        let mut evidence = super::TestEvidence::default();
        let mut garbage = b"test ".to_vec();
        garbage.extend_from_slice(&[u8::MAX; 9000]);
        garbage.push(b'\n');
        for &byte in &garbage {
            evidence.observe(byte);
        }
        assert!(
            !evidence.truncated,
            "garbage without a libtest separator marked as truncated evidence"
        );
        assert!(evidence.names.is_empty(), "names: {:?}", evidence.names);
        evidence = super::TestEvidence::default();
        let long_name = "a".repeat(9000);
        assert!(long_name.len() > super::MAX_EVIDENCE_PREFIX);
        let long_line = format!("test {long_name} ... ok\n");
        for &byte in long_line.as_bytes() {
            evidence.observe(byte);
        }
        assert!(
            evidence.truncated,
            "overlong valid libtest name produced no truncated evidence"
        );
        assert!(
            evidence.names.is_empty(),
            "overlong name retained unbounded: {:?}",
            evidence.names.len()
        );
        for &byte in b"running 0 tests\n" {
            evidence.observe(byte);
        }
        assert_eq!(
            evidence.empty,
            Some(true),
            "banner after overlong name lost"
        );
        for &byte in b"test probe::kept ... ok\nrunning 1 test\n" {
            evidence.observe(byte);
        }
        assert_eq!(evidence.names, ["probe::kept"]);
        assert_eq!(evidence.empty, Some(false));
        assert!(
            evidence.truncated,
            "truncated evidence lost after later lines"
        );
    }

    #[test]
    fn runner_path_resolves_sibling_link_through_symlinked_directory() -> Test {
        let root =
            env::temp_dir().join(format!("crabinary-runnerpath-link-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let root = fs::canonicalize(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let parent = root.join("parent");
        fs::create_dir(&parent)?;
        let exe = parent.join("probe");
        fs::write(&exe, "probe")?;
        let different = parent.join("different");
        fs::create_dir(&different)?;
        fs::create_dir(different.join("nested"))?;
        fs::write(different.join("resource"), "real-resource")?;
        fs::write(parent.join("resource"), "lexical-resource")?;
        symlink("different/nested", parent.join("sub"))?;
        symlink("sub/../resource", parent.join("data"))?;
        assert_eq!(fs::read_to_string(parent.join("data"))?, "real-resource");
        assert_eq!(
            fs::read_to_string(parent.join("resource"))?,
            "lexical-resource"
        );
        let file = fs::File::open(&exe)?;
        let view = super::RunnerPath::new(&exe, &file, 23, Launch::Wrapped)?;
        let view_dir = view
            .executable
            .parent()
            .ok_or("missing runner view directory")?
            .to_path_buf();
        assert_eq!(
            fs::read_to_string(view_dir.join("resource"))?,
            "lexical-resource"
        );
        assert_eq!(fs::read_to_string(view_dir.join("data"))?, "real-resource");
        Ok(())
    }
}
