//! Cross-host lock-file control channel holding Cargo runtime execution until build validation.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fs::{self, File};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cargo_1_101::ResolvedRunner;

static CAPTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

const LAUNCHER_NAME: &str = if cfg!(windows) {
    "crab-capture-gate.exe"
} else {
    "crab-capture-gate"
};

pub(super) struct CaptureControl {
    dir: PathBuf,
    hold: Option<File>,
}

impl CaptureControl {
    pub(super) fn start() -> io::Result<Self> {
        let root = platform::fs::temporary_root()?;
        let dir = allocate_unguessable_private_dir(&root)?;
        let mut control = Self { dir, hold: None };
        let hold = open_control_file(&control.dir.join("hold"))?;
        hold.lock()?;
        control.hold = Some(hold);
        Ok(control)
    }

    pub(super) fn dir_path(&self) -> &Path {
        &self.dir
    }

    pub(super) fn prepare_launcher(&self, crab: &Path) -> io::Result<&'static str> {
        let dst = self.dir.join(LAUNCHER_NAME);
        if !dst.exists() {
            fs::hard_link(crab, &dst).or_else(|_| fs::copy(crab, &dst).map(|_| ()))?;
        }
        Ok(LAUNCHER_NAME)
    }

    pub(super) fn write_chain_spec(
        &self,
        slot: usize,
        runner: &ResolvedRunner,
    ) -> io::Result<String> {
        let name = format!("chain-{slot}");
        let mut file = open_control_file(&self.dir.join(&name))?;
        write_chain_payload(&mut file, runner)?;
        file.flush()?;
        Ok(name)
    }

    pub(super) fn release(&mut self) -> io::Result<()> {
        let mut marker = open_control_file(&self.dir.join("allow"))?;
        marker.write_all(b"1")?;
        marker.flush()?;
        drop(self.hold.take());
        Ok(())
    }

    pub(super) fn abort_and_terminate_children(&mut self) {
        drop(self.hold.take());
        let Ok(contents) = fs::read_to_string(self.dir.join("children")) else {
            return;
        };
        for line in contents.lines() {
            terminate_recorded_child(line);
        }
    }
}

impl Drop for CaptureControl {
    fn drop(&mut self) {
        drop(self.hold.take());
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn write_chain_payload(file: &mut File, runner: &ResolvedRunner) -> io::Result<()> {
    match runner {
        ResolvedRunner::AmbiguousCfg => file.write_all(b"AMBIGUOUS\0"),
        ResolvedRunner::Selected { words, .. } => {
            file.write_all(b"OK\0")?;
            for word in words {
                file.write_all(word.as_bytes())?;
                file.write_all(b"\0")?;
            }
            Ok(())
        }
    }
}

fn allocate_unguessable_private_dir(root: &Path) -> io::Result<PathBuf> {
    let mut last_err = io::Error::new(io::ErrorKind::AlreadyExists, "capture dir collision");
    for attempt in 0_u64..64 {
        let candidate = root.join(random_capture_dir_name(attempt));
        if fs::symlink_metadata(&candidate).is_ok() {
            continue;
        }
        match create_private_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn random_capture_dir_name(attempt: u64) -> String {
    let seq = CAPTURE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(platform::process::current_process_id());
    let hi = hash_entropy(pid ^ seq, attempt);
    let lo = hash_entropy(seq.rotate_left(17), attempt ^ 0x9E37_79B9_7F4A_7C15);
    format!("crab-cap-{hi:016x}{lo:016x}")
}

fn hash_entropy(a: u64, b: u64) -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(a);
    hasher.write_u64(b);
    hasher.finish()
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    match platform::fs::ensure_owned_private_directory(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            fs::create_dir(dir)?;
            let _ = platform::fs::make_directory_private(dir);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn open_control_file(path: &Path) -> io::Result<File> {
    match platform::fs::open_private_update_file(path) {
        Ok(file) => Ok(file),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path),
        Err(err) => Err(err),
    }
}

fn terminate_recorded_child(line: &str) {
    let mut parts = line.split_whitespace();
    let (Some(pid_str), Some(start_str)) = (parts.next(), parts.next()) else {
        return;
    };
    let (Ok(pid), Ok(start)) = (pid_str.parse::<u32>(), start_str.parse::<u64>()) else {
        return;
    };
    let _ = platform::process::terminate_if_current(pid, start);
}

/// Terminates live descendants of `root_pid` verified by their host start token.
pub(super) fn terminate_descendants_of(root_pid: u32) {
    let Ok(table) = platform::process::table() else {
        return;
    };
    for (&pid, info) in &table {
        if pid != root_pid && has_ancestor(pid, root_pid, &table) {
            let _ = platform::process::terminate_if_current(pid, info.start);
        }
    }
}

fn has_ancestor(
    mut current: u32,
    ancestor: u32,
    table: &BTreeMap<u32, platform::process::Process>,
) -> bool {
    for _ in 0..32 {
        let Some(proc_info) = table.get(&current) else {
            return false;
        };
        if proc_info.parent == ancestor {
            return true;
        }
        if proc_info.parent == 0 || proc_info.parent == current {
            return false;
        }
        current = proc_info.parent;
    }
    false
}
