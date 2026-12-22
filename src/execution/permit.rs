use super::{CrabinaryError, Result, invalid, io, job_limit};
use crate::measurement::parse_proc_stat_ticks;
use rustix::fs::{FlockOperation, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, geteuid, getppid};
use std::collections::HashMap;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
const POLL_INTERVAL: Duration = Duration::from_millis(2);
const MAX_POLL_INTERVAL: Duration = Duration::from_millis(20);

pub(super) type MemoryReader = Arc<dyn Fn() -> String + Send + Sync>;

#[must_use]
pub(super) struct PermitPool {
    dir: PathBuf,
    meminfo: MemoryReader,
    _registration: Option<PermitGuard>,
    handoff: Option<Handoff>,
}

#[must_use]
pub(super) struct PermitGuard {
    path: PathBuf,
    ticket_file: File,
}

/// A single-slot loan bound to the recorded runner subtree.
/// A contiguous parent chain from the borrower reaches the
/// recorded runner, whose parent is the verified holder.
pub(super) struct Handoff {
    runner: Pid,
    owner: Pid,
    exe: (u64, u64),
    seq: u64,
    ticket: File,
}

struct ControlLock {
    file: File,
}

#[derive(Clone, Copy)]
enum EntryKind {
    Registration,
    Waiting,
    Holding,
    Borrowed,
}

enum Admission {
    Immediate,
    Enqueue,
    Waiting(u64, PermitGuard),
}

struct Scan {
    waiting: Vec<u64>,
    active: HashMap<u64, EntryKind>,
    configured: Option<usize>,
    max_seq: u64,
}

fn uid() -> u32 {
    geteuid().as_raw()
}

pub(super) fn default_dir() -> PathBuf {
    PathBuf::from("/tmp").join(format!("crabinary-permits-{}", uid()))
}

fn verify_private_dir(path: &Path, meta: &fs::Metadata) -> Result<()> {
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o7777 != DIR_MODE {
        return Err(invalid(format!(
            "expected owner-only 0700 permit directory: {}",
            path.display()
        )));
    }
    Ok(())
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => return verify_private_dir(path, &meta),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(io(err)),
    }
    match DirBuilder::new().mode(DIR_MODE).create(path) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(io(err)),
    }
    let meta = fs::symlink_metadata(path).map_err(io)?;
    verify_private_dir(path, &meta)
}

fn verify_file(path: &Path, file: &File) -> Result<()> {
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.uid() != uid() || meta.mode() & 0o7777 != FILE_MODE {
        return Err(invalid(format!("invalid permit file: {}", path.display())));
    }
    Ok(())
}

fn private_file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .mode(FILE_MODE)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed());
    options
}

fn unlock(file: &File) {
    let _ = rustix::fs::flock(file, FlockOperation::Unlock);
}

fn locked_exclusively(file: &File) -> bool {
    match rustix::fs::flock(file, FlockOperation::NonBlockingLockShared) {
        Err(Errno::WOULDBLOCK) => true,
        Ok(()) => {
            unlock(file);
            false
        }
        Err(_) => false,
    }
}

fn control_file(dir: &Path) -> Result<File> {
    let path = dir.join("ctl");
    let file = private_file_options()
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(io)?;
    verify_file(&path, &file)?;
    Ok(file)
}

fn lock_control(dir: &Path) -> Result<ControlLock> {
    let file = control_file(dir)?;
    rustix::fs::flock(&file, FlockOperation::LockExclusive).map_err(|err| io(err.into()))?;
    Ok(ControlLock { file })
}

fn try_lock_control(dir: &Path) -> Result<Option<ControlLock>> {
    let file = control_file(dir)?;
    match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(ControlLock { file })),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(err) => Err(io(err.into())),
    }
}

impl Drop for ControlLock {
    fn drop(&mut self) {
        unlock(&self.file);
    }
}

fn classify(name: &str) -> Option<(EntryKind, u64)> {
    let (prefix, seq) = name.split_once('-')?;
    let kind = match prefix {
        "reg" => EntryKind::Registration,
        "wait" => EntryKind::Waiting,
        "hold" => EntryKind::Holding,
        "borrow" => EntryKind::Borrowed,
        _ => return None,
    };
    Some((kind, seq.parse::<u64>().ok()?))
}

fn open_existing(path: &Path) -> Result<Option<File>> {
    let file = match private_file_options().open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io(err)),
    };
    verify_file(path, &file)?;
    Ok(Some(file))
}

fn read_limit(file: &mut File) -> Result<usize> {
    let mut value = String::new();
    file.read_to_string(&mut value).map_err(io)?;
    value
        .trim()
        .parse::<usize>()
        .map_err(|_| invalid("malformed permit registration"))
}

fn remove_abandoned(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io(err)),
    }
}

fn scan_live(path: &Path, kind: EntryKind, seq: u64, scan: &mut Scan) -> Result<()> {
    let Some(mut file) = open_existing(path)? else {
        return Ok(());
    };
    match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {
            return remove_abandoned(path);
        }
        Err(Errno::WOULDBLOCK) => {}
        Err(err) => return Err(io(err.into())),
    }
    match kind {
        EntryKind::Registration => {
            let limit = read_limit(&mut file)?;
            scan.configured = Some(scan.configured.map_or(limit, |old| old.min(limit)));
        }
        EntryKind::Waiting => scan.waiting.push(seq),
        EntryKind::Holding => {
            scan.active.entry(seq).or_insert(kind);
        }
        EntryKind::Borrowed => {
            scan.active.insert(seq, kind);
        }
    }
    Ok(())
}

fn scan(dir: &Path) -> Result<Scan> {
    let mut scan = Scan {
        waiting: Vec::new(),
        active: HashMap::new(),
        configured: None,
        max_seq: 0,
    };
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        let Some((kind, seq)) = name.to_str().and_then(classify) else {
            continue;
        };
        scan.max_seq = scan.max_seq.max(seq);
        scan_live(&entry.path(), kind, seq, &mut scan)?;
    }
    Ok(scan)
}

fn create_locked(path: PathBuf) -> Result<PermitGuard> {
    let ticket_file = private_file_options()
        .create_new(true)
        .open(&path)
        .map_err(io)?;
    let guard = PermitGuard { path, ticket_file };
    verify_file(&guard.path, &guard.ticket_file)?;
    rustix::fs::flock(&guard.ticket_file, FlockOperation::LockExclusive)
        .map_err(|err| io(err.into()))?;
    Ok(guard)
}

impl PermitGuard {
    fn dir(&self) -> PathBuf {
        self.path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(default_dir, Path::to_path_buf)
    }

    fn record_child(&mut self, pid: u32) -> std::io::Result<()> {
        let record = pid.to_ne_bytes();
        self.ticket_file.seek(SeekFrom::Start(0))?;
        self.ticket_file.write_all(&record)?;
        self.ticket_file.set_len(4)?;
        Ok(())
    }

    pub(super) fn spawn(&mut self, cmd: &mut Command) -> Result<Child> {
        let _control = lock_control(&self.dir())?;
        if self.is_borrowed() && is_supervisor_command(cmd) {
            cmd.stdin(Stdio::from(self.ticket_file.try_clone().map_err(io)?));
        }
        let mut child = cmd
            .env_remove("CRABINARY_OBSERVE_FILE")
            .spawn()
            .map_err(io)?;
        if let Err(err) = self.record_child(child.id()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io(err));
        }
        Ok(child)
    }

    fn ticket_classification(&self) -> Option<(EntryKind, u64)> {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(classify)
    }

    pub(super) fn is_borrowed(&self) -> bool {
        matches!(self.ticket_classification(), Some((EntryKind::Borrowed, _)))
    }

    fn clear_record(&mut self) -> Result<()> {
        self.ticket_file.seek(SeekFrom::Start(0)).map_err(io)?;
        self.ticket_file.set_len(0).map_err(io)?;
        Ok(())
    }

    fn holding_seq(&self) -> Option<u64> {
        match self.ticket_classification() {
            Some((EntryKind::Holding, seq)) => Some(seq),
            _ => None,
        }
    }

    pub(super) fn handback_path(&self) -> Option<PathBuf> {
        self.holding_seq()
            .map(|seq| self.dir().join(format!("borrow-{seq}")))
    }

    pub(super) fn clear_child(&mut self) -> Result<()> {
        let Some(handback) = self.handback_path() else {
            let _control = lock_control(&self.dir())?;
            return self.clear_record();
        };
        let ticket = {
            let _control = lock_control(&self.dir())?;
            self.clear_record()?;
            open_existing(&handback)?
        };
        match ticket {
            Some(ticket) => wait_for_borrow_release(&ticket),
            None => Ok(()),
        }
    }
}

fn wait_for_borrow_release(ticket: &File) -> Result<()> {
    loop {
        match rustix::fs::flock(ticket, FlockOperation::LockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::INTR) => {}
            Err(err) => return Err(io(err.into())),
        }
    }
}

fn is_supervisor_command(cmd: &Command) -> bool {
    if cmd
        .get_args()
        .next()
        .is_none_or(|arg| arg.to_str() != Some("--build-script-supervisor"))
    {
        return false;
    }
    let Ok(binary) = super::inputs::binary(false) else {
        return false;
    };
    let Some(exe) = exe_id(&binary) else {
        return false;
    };
    exe_id(Path::new(cmd.get_program())) == Some(exe)
}

fn parent_pid(pid: Pid) -> Option<Pid> {
    let pid = pid.as_raw_pid();
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let parent = parse_proc_stat_ticks(&stat).ok()?.ppid;
    Pid::from_raw(i32::try_from(parent).ok()?)
}

fn exe_id(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

fn pid_exe_id(pid: Pid) -> Option<(u64, u64)> {
    let pid = pid.as_raw_pid();
    exe_id(&PathBuf::from(format!("/proc/{pid}/exe")))
}

fn self_pid() -> Option<Pid> {
    Pid::from_raw(i32::try_from(std::process::id()).ok()?)
}

impl Handoff {
    pub(super) fn for_runner_subtree() -> Option<Self> {
        let exe = exe_id(Path::new("/proc/self/exe"))?;
        let dir = default_dir();
        verify_private_dir(&dir, &fs::symlink_metadata(&dir).ok()?).ok()?;
        let _control = lock_control(&dir).ok()?;
        let mut seen = Vec::new();
        let mut ancestor = self_pid()?;
        loop {
            if seen.contains(&ancestor) {
                return None;
            }
            seen.push(ancestor);
            let owner = parent_pid(ancestor)?;
            if pid_exe_id(owner) == Some(exe)
                && let Ok(entries) = fs::read_dir(format!("/proc/{}/fd", owner.as_raw_pid()))
                && let Some(handoff) = entries
                    .flatten()
                    .find_map(|fd| Self::from_holder(&fd.path(), &dir, ancestor, owner, exe))
            {
                return Some(handoff);
            }
            ancestor = owner;
        }
    }

    fn from_holder(
        fd: &Path,
        dir: &Path,
        runner: Pid,
        owner: Pid,
        exe: (u64, u64),
    ) -> Option<Self> {
        let path = fs::read_link(fd).ok()?;
        if path.parent()? != dir {
            return None;
        }
        let (EntryKind::Holding, seq) = classify(path.file_name()?.to_str()?)? else {
            return None;
        };
        let mut ticket = open_existing(&path).ok()??;
        let meta = ticket.metadata().ok()?;
        let held = fs::metadata(fd).ok()?;
        let mut record = [0; size_of::<u32>()];
        if (held.dev(), held.ino()) != (meta.dev(), meta.ino())
            || meta.nlink() != 1
            || usize::try_from(meta.len()).ok()? != record.len()
        {
            return None;
        }
        ticket.read_exact(&mut record).ok()?;
        (record == runner.as_raw_pid().to_ne_bytes() && locked_exclusively(&ticket)).then_some(
            Self {
                runner,
                owner,
                exe,
                seq,
                ticket,
            },
        )
    }

    fn in_runner_subtree(&self) -> bool {
        if parent_pid(self.runner) != Some(self.owner)
            || pid_exe_id(self.owner) != Some(self.exe)
            || !self.ticket_still_holds_runner()
        {
            return false;
        }
        if self_pid() == Some(self.runner) {
            return true;
        }
        let mut seen = Vec::new();
        let mut ancestor = getppid();
        while let Some(current) = ancestor {
            if current == self.runner {
                return true;
            }
            if current == self.owner || seen.contains(&current) {
                return false;
            }
            seen.push(current);
            ancestor = parent_pid(current);
        }
        false
    }

    fn ticket_still_holds_runner(&self) -> bool {
        let path = default_dir().join(format!("hold-{}", self.seq));
        let Ok(Some(mut ticket)) = open_existing(&path) else {
            return false;
        };
        let Ok(meta) = ticket.metadata() else {
            return false;
        };
        let Ok(recorded) = self.ticket.metadata() else {
            return false;
        };
        if (meta.dev(), meta.ino()) != (recorded.dev(), recorded.ino())
            || meta.nlink() != 1
            || usize::try_from(meta.len()).ok() != Some(size_of::<u32>())
            || !locked_exclusively(&ticket)
        {
            return false;
        }
        let mut record = [0; size_of::<u32>()];
        if ticket.read_exact(&mut record).is_err()
            || record != self.runner.as_raw_pid().to_ne_bytes()
        {
            return false;
        }
        let Ok(entries) = fs::read_dir(format!("/proc/{}/fd", self.owner.as_raw_pid())) else {
            return false;
        };
        entries.flatten().any(|fd| {
            let held_meta = fs::metadata(fd.path());
            fs::read_link(fd.path()).is_ok_and(|linked| linked == path)
                && held_meta.is_ok_and(|held| (held.dev(), held.ino()) == (meta.dev(), meta.ino()))
        })
    }

    fn available(&self, scan: &Scan) -> bool {
        matches!(scan.active.get(&self.seq), Some(EntryKind::Holding))
            && self.in_runner_subtree()
            && self.ticket.metadata().is_ok_and(|meta| meta.nlink() == 1)
    }
}

fn proc_meminfo() -> String {
    fs::read_to_string("/proc/meminfo").unwrap_or_default()
}

impl PermitPool {
    pub(super) fn host(configured: usize) -> Result<Self> {
        Self::open(default_dir(), Some(configured), Arc::new(proc_meminfo))
    }

    pub(super) fn unregistered() -> Result<Self> {
        Self::open(default_dir(), None, Arc::new(proc_meminfo))
    }

    #[cfg(test)]
    pub(super) fn in_dir(
        dir: PathBuf,
        configured: impl Into<Option<usize>>,
        meminfo: MemoryReader,
    ) -> Result<Self> {
        Self::open(dir, configured.into(), meminfo)
    }

    fn open(dir: PathBuf, configured: Option<usize>, meminfo: MemoryReader) -> Result<Self> {
        ensure_private_dir(&dir)?;
        let registration = if let Some(limit) = configured {
            let _lock = lock_control(&dir)?;
            let seq = scan(&dir)?.max_seq + 1;
            let mut registration = create_locked(dir.join(format!("reg-{seq}")))?;
            writeln!(registration.ticket_file, "{}", limit.max(1)).map_err(io)?;
            Some(registration)
        } else {
            None
        };
        Ok(Self {
            dir,
            meminfo,
            _registration: registration,
            handoff: None,
        })
    }

    pub(super) fn with_handoff(mut self, handoff: Option<Handoff>) -> Self {
        self.handoff = handoff;
        self
    }

    fn effective_limit(&self, scan: &Scan) -> usize {
        let jobs = scan
            .configured
            .unwrap_or_else(|| thread::available_parallelism().map_or(1, usize::from));
        job_limit(jobs, &(self.meminfo)())
    }

    #[cfg(test)]
    pub(super) fn live_limit(&self) -> Result<usize> {
        let _lock = lock_control(&self.dir)?;
        let scan = scan(&self.dir)?;
        Ok(self.effective_limit(&scan))
    }

    pub(super) fn acquire(&self) -> Result<PermitGuard> {
        self.acquire_cancellable(|| false)
    }

    pub(super) fn acquire_cancellable(&self, cancelled: impl Fn() -> bool) -> Result<PermitGuard> {
        let mut admission = Admission::Enqueue;
        let mut delay = POLL_INTERVAL;
        loop {
            if cancelled() {
                return Err(CrabinaryError::Cancelled);
            }
            if let Some(permit) = self.try_admit(&mut admission)? {
                return Ok(permit);
            }
            thread::sleep(delay);
            delay = (delay * 2).min(MAX_POLL_INTERVAL);
        }
    }

    pub(super) fn try_acquire(&self) -> Result<Option<PermitGuard>> {
        self.try_admit(&mut Admission::Immediate)
    }

    fn try_admit(&self, admission: &mut Admission) -> Result<Option<PermitGuard>> {
        let Some(_lock) = try_lock_control(&self.dir)? else {
            return Ok(None);
        };
        let scan = scan(&self.dir)?;
        if let Some(handoff) = &self.handoff
            && handoff.available(&scan)
        {
            return create_locked(self.dir.join(format!("borrow-{}", handoff.seq))).map(Some);
        }
        let seq = match admission {
            Admission::Waiting(seq, _) => *seq,
            Admission::Immediate | Admission::Enqueue => scan.max_seq + 1,
        };
        if scan.waiting.iter().any(|&other| other < seq)
            || scan.active.len() >= self.effective_limit(&scan)
        {
            if matches!(admission, Admission::Enqueue) {
                let ticket = create_locked(self.dir.join(format!("wait-{seq}")))?;
                *admission = Admission::Waiting(seq, ticket);
            }
            return Ok(None);
        }
        let holding = self.dir.join(format!("hold-{seq}"));
        if let Admission::Waiting(_, mut ticket) =
            std::mem::replace(admission, Admission::Immediate)
        {
            fs::rename(&ticket.path, &holding).map_err(io)?;
            ticket.path = holding;
            return Ok(Some(ticket));
        }
        create_locked(holding).map(Some)
    }
}

impl Drop for PermitGuard {
    fn drop(&mut self) {
        let _ = remove_abandoned(&self.path);
        unlock(&self.ticket_file);
    }
}
