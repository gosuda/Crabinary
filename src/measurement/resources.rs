//! Physical storage accounting, `/proc` process-tree CPU sampling, and `CPython` probing (`SPEC.md` 9).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::Duration;

use crate::error::CrabinaryError;

const POSIX_BLOCK_BYTES: u64 = 512;
const NANOS_PER_SEC: u128 = 1_000_000_000;

/// Single point-in-time storage measurement separating logical size from deduplicated physical blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageSnapshot {
    /// Sum of logical file lengths across visited regular files.
    pub logical_bytes: u64,
    /// Sum of `st_blocks * 512` counted once per unique `(st_dev, st_ino)`.
    pub physical_bytes: u64,
    /// Count of distinct `(st_dev, st_ino)` pairs inspected.
    pub unique_inodes: u64,
}

/// Summary comparing peak physical storage prior to cleanup against post-cleanup residency (`SPEC.md` 9.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageReport {
    /// Maximum physical bytes observed across all recorded snapshots.
    pub peak_physical_bytes: u64,
    /// Physical bytes remaining after cleanup completes.
    pub post_cleanup_physical_bytes: u64,
    /// Logical bytes remaining after cleanup completes.
    pub post_cleanup_logical_bytes: u64,
    /// Distinct inodes remaining after cleanup completes.
    pub unique_inodes: u64,
}

/// Stateful accumulator recording peak storage before cleanup across an edit sequence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageTracker {
    peak_physical_bytes: u64,
    latest: StorageSnapshot,
}

impl StorageTracker {
    /// Measures all `roots` together and updates the peak physical watermark.
    ///
    /// # Errors
    ///
    /// Propagates unexpected filesystem errors encountered while traversing `roots`.
    pub fn record(&mut self, roots: &[&Path]) -> Result<StorageSnapshot, CrabinaryError> {
        let snapshot = measure_storage(roots)?;
        self.peak_physical_bytes = self.peak_physical_bytes.max(snapshot.physical_bytes);
        self.latest = snapshot;
        Ok(snapshot)
    }

    /// Returns the peak physical bytes recorded so far.
    #[must_use]
    pub const fn peak_physical_bytes(&self) -> u64 {
        self.peak_physical_bytes
    }

    /// Takes the final post-cleanup snapshot and yields the combined [`StorageReport`].
    ///
    /// # Errors
    ///
    /// Propagates unexpected filesystem errors encountered while traversing `roots`.
    pub fn finish_after_cleanup(self, roots: &[&Path]) -> Result<StorageReport, CrabinaryError> {
        let final_snap = measure_storage(roots)?;
        Ok(StorageReport {
            peak_physical_bytes: self.peak_physical_bytes.max(final_snap.physical_bytes),
            post_cleanup_physical_bytes: final_snap.physical_bytes,
            post_cleanup_logical_bytes: final_snap.logical_bytes,
            unique_inodes: final_snap.unique_inodes,
        })
    }
}

/// Returns deduplicated physical bytes (`st_blocks * 512`) across all `roots`.
///
/// Hard links shared within or across `roots` are counted once per `(st_dev, st_ino)`.
/// Symlinks are never followed, and absent roots contribute zero bytes.
///
/// # Errors
///
/// Propagates unexpected filesystem errors other than `NotFound`.
pub fn physical_storage_bytes(roots: &[&Path]) -> Result<u64, CrabinaryError> {
    Ok(measure_storage(roots)?.physical_bytes)
}

/// Measures logical bytes, deduplicated physical bytes, and inode count across `roots`.
///
/// # Errors
///
/// Propagates unexpected filesystem errors other than `NotFound`.
pub fn measure_storage(roots: &[&Path]) -> Result<StorageSnapshot, CrabinaryError> {
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut stack: Vec<PathBuf> = roots.iter().map(|path| (*path).to_path_buf()).collect();
    let mut totals = StorageSnapshot::default();

    while let Some(current) = stack.pop() {
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(CrabinaryError::io_path("stat storage path", current, err)),
        };
        let file_type = meta.file_type();
        if file_type.is_file() {
            totals.logical_bytes = totals.logical_bytes.saturating_add(meta.len());
        }
        let key = (meta.dev(), meta.ino());
        if seen.insert(key) {
            totals.unique_inodes = totals.unique_inodes.saturating_add(1);
            totals.physical_bytes = totals
                .physical_bytes
                .saturating_add(meta.blocks().saturating_mul(POSIX_BLOCK_BYTES));
            if file_type.is_dir() {
                push_dir_entries(&current, &mut stack)?;
            }
        }
    }
    Ok(totals)
}

fn push_dir_entries(dir: &Path, stack: &mut Vec<PathBuf>) -> Result<(), CrabinaryError> {
    let reader = match fs::read_dir(dir) {
        Ok(reader) => reader,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(CrabinaryError::io_path("read storage directory", dir, err)),
    };
    for entry in reader {
        match entry {
            Ok(item) => stack.push(item.path()),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(CrabinaryError::io_path(
                    "iterate storage directory",
                    dir,
                    err,
                ));
            }
        }
    }
    Ok(())
}

/// Aggregated user and kernel CPU durations for a process or process tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTime {
    /// CPU time spent in user space.
    pub user: Duration,
    /// CPU time spent in kernel space.
    pub system: Duration,
}

impl CpuTime {
    /// Returns combined user and kernel CPU time.
    #[must_use]
    pub const fn total(self) -> Duration {
        self.user.saturating_add(self.system)
    }

    /// Computes saturating elapsed CPU time since an earlier snapshot `earlier`.
    #[must_use]
    pub const fn saturating_since(self, earlier: Self) -> Self {
        Self {
            user: self.user.saturating_sub(earlier.user),
            system: self.system.saturating_sub(earlier.system),
        }
    }
}

/// Parsed fields extracted from a Linux `/proc/<pid>/stat` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcStatSample {
    /// Parent process identifier (`ppid`, field 4).
    pub ppid: u32,
    /// Process user-mode clock ticks (`utime`, field 14).
    pub utime_ticks: u64,
    /// Process kernel-mode clock ticks (`stime`, field 15).
    pub stime_ticks: u64,
    /// Reaped children user-mode ticks (`cutime`, field 16).
    pub cutime_ticks: u64,
    /// Reaped children kernel-mode ticks (`cstime`, field 17).
    pub cstime_ticks: u64,
}

/// Parses a single `/proc/<pid>/stat` line, safely skipping `comm` names containing spaces or `)`.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] if the line lacks a closing `)` or numeric fields.
pub fn parse_proc_stat_ticks(stat_line: &str) -> Result<ProcStatSample, CrabinaryError> {
    let Some(close_paren) = stat_line.rfind(')') else {
        return Err(CrabinaryError::InvalidInput {
            context: "parse_proc_stat_ticks",
            detail: "missing closing parenthesis after comm field".to_owned(),
        });
    };
    let rest = stat_line.get(close_paren + 1..).unwrap_or("");
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let parse_u32 = |idx: usize| -> Result<u32, CrabinaryError> {
        fields
            .get(idx)
            .ok_or_else(|| CrabinaryError::InvalidInput {
                context: "parse_proc_stat_ticks",
                detail: format!("missing field index {idx}"),
            })?
            .parse::<u32>()
            .map_err(|err| CrabinaryError::InvalidInput {
                context: "parse_proc_stat_ticks",
                detail: format!("invalid u32 at field {idx}: {err}"),
            })
    };
    let parse_u64 = |idx: usize| -> Result<u64, CrabinaryError> {
        fields
            .get(idx)
            .ok_or_else(|| CrabinaryError::InvalidInput {
                context: "parse_proc_stat_ticks",
                detail: format!("missing field index {idx}"),
            })?
            .parse::<u64>()
            .map_err(|err| CrabinaryError::InvalidInput {
                context: "parse_proc_stat_ticks",
                detail: format!("invalid u64 at field {idx}: {err}"),
            })
    };

    Ok(ProcStatSample {
        ppid: parse_u32(1)?,
        utime_ticks: parse_u64(11)?,
        stime_ticks: parse_u64(12)?,
        cutime_ticks: parse_u64(13)?,
        cstime_ticks: parse_u64(14)?,
    })
}

fn ticks_to_duration(ticks: u64, hz: u64) -> Duration {
    let safe_hz = hz.max(1);
    let secs = ticks / safe_hz;
    let rem = ticks % safe_hz;
    let nanos = u32::try_from((u128::from(rem) * NANOS_PER_SEC) / u128::from(safe_hz)).unwrap_or(0);
    Duration::new(secs, nanos)
}

/// Reads CPU ticks for the current process and its waited-for children from `/proc/self/stat`.
///
/// # Errors
///
/// Returns [`CrabinaryError::Io`] or [`CrabinaryError::InvalidInput`] if `/proc/self/stat` cannot be parsed.
pub fn self_cpu_time() -> Result<CpuTime, CrabinaryError> {
    let line = fs::read_to_string("/proc/self/stat")
        .map_err(|err| CrabinaryError::io_path("read /proc/self/stat", "/proc/self/stat", err))?;
    let sample = parse_proc_stat_ticks(&line)?;
    let hz = rustix::param::clock_ticks_per_second();
    Ok(CpuTime {
        user: ticks_to_duration(sample.utime_ticks.saturating_add(sample.cutime_ticks), hz),
        system: ticks_to_duration(sample.stime_ticks.saturating_add(sample.cstime_ticks), hz),
    })
}

/// Sums user and kernel CPU time across `root_pid` and all live descendants in `/proc`.
///
/// Includes `cutime` and `cstime` so already-reaped children remain accounted for (`SPEC.md` 9.2 `B7`).
///
/// # Errors
///
/// Returns an error if `root_pid` cannot be read or `/proc` is unavailable.
pub fn process_tree_cpu_time(root_pid: u32) -> Result<CpuTime, CrabinaryError> {
    let root_path = if root_pid == process::id() {
        PathBuf::from("/proc/self/stat")
    } else {
        PathBuf::from(format!("/proc/{root_pid}/stat"))
    };
    let root_line = fs::read_to_string(&root_path)
        .map_err(|err| CrabinaryError::io_path("read root process stat", &root_path, err))?;
    let root_sample = parse_proc_stat_ticks(&root_line)?;

    let mut samples: HashMap<u32, ProcStatSample> = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    samples.insert(root_pid, root_sample);

    let proc_entries =
        fs::read_dir("/proc").map_err(|err| CrabinaryError::io_path("read /proc", "/proc", err))?;
    for entry in proc_entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == root_pid {
            continue;
        }
        let stat_path = entry.path().join("stat");
        let Ok(line) = fs::read_to_string(&stat_path) else {
            continue;
        };
        let Ok(sample) = parse_proc_stat_ticks(&line) else {
            continue;
        };
        children.entry(sample.ppid).or_default().push(pid);
        samples.insert(pid, sample);
    }

    let mut visited = HashSet::new();
    let mut queue = vec![root_pid];
    let mut user_ticks = 0_u64;
    let mut system_ticks = 0_u64;
    while let Some(pid) = queue.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if let Some(sample) = samples.get(&pid) {
            user_ticks = user_ticks
                .saturating_add(sample.utime_ticks)
                .saturating_add(sample.cutime_ticks);
            system_ticks = system_ticks
                .saturating_add(sample.stime_ticks)
                .saturating_add(sample.cstime_ticks);
        }
        if let Some(kids) = children.get(&pid) {
            queue.extend(kids.iter().copied());
        }
    }

    let hz = rustix::param::clock_ticks_per_second();
    Ok(CpuTime {
        user: ticks_to_duration(user_ticks, hz),
        system: ticks_to_duration(system_ticks, hz),
    })
}

/// Metadata identifying the host `CPython` interpreter used for Section 9.1 `R1` baselines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PythonProbe {
    /// Resolved interpreter executable path reported by `sys.executable`.
    pub executable: PathBuf,
    /// First line of `sys.version`.
    pub version: String,
    /// Value of `platform.python_implementation()`; always `"CPython"`.
    pub implementation: String,
}

/// Probes `python3` on `PATH` and rejects non-`CPython` interpreters (`SPEC.md` 9.1).
///
/// # Errors
///
/// Returns [`CrabinaryError::Process`] if `python3` cannot run or [`CrabinaryError::InvalidInput`]
/// if the interpreter is not `CPython` or emits malformed output.
pub fn probe_cpython() -> Result<PythonProbe, CrabinaryError> {
    let script = "import platform, sys; print(platform.python_implementation()); print(sys.version.splitlines()[0]); print(sys.executable)";
    let output = Command::new("python3")
        .args(["-c", script])
        .output()
        .map_err(|err| CrabinaryError::Process {
            program: "python3".to_owned(),
            detail: err.to_string(),
        })?;
    if !output.status.success() {
        return Err(CrabinaryError::Process {
            program: "python3".to_owned(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    let stdout = String::from_utf8(output.stdout).map_err(|err| CrabinaryError::InvalidInput {
        context: "probe_cpython",
        detail: err.to_string(),
    })?;
    let mut lines = stdout.lines();
    let implementation = lines.next().unwrap_or("").trim().to_owned();
    let version = lines.next().unwrap_or("").trim().to_owned();
    let executable = lines.next().unwrap_or("").trim().to_owned();
    if implementation != "CPython" || version.is_empty() || executable.is_empty() {
        return Err(CrabinaryError::InvalidInput {
            context: "probe_cpython",
            detail: format!(
                "expected CPython with version and executable, got impl={implementation:?} version={version:?}"
            ),
        });
    }
    Ok(PythonProbe {
        executable: PathBuf::from(executable),
        version,
        implementation,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("crabinary-measure-{label}-{}-{id}", process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Property: hard links across roots are counted once, directory symlink cycles terminate, and peak survives cleanup.
    /// Seam: [`measure_storage`], [`physical_storage_bytes`], and [`StorageTracker`].
    /// Oracle: `SPEC.md` Section 9.2 `(st_dev, st_ino)` deduplication and peak vs post-cleanup distinction.
    /// Fault: double-counting hard-linked store blobs, hanging on symlink cycles, or losing pre-cleanup peak.
    /// Probe: dropping `seen.insert(key)` causes `combined.physical_bytes == expected_upper`.
    #[test]
    fn physical_storage_deduplicates_hard_links_across_roots_and_tracks_peak() {
        let root_a = temp_dir("storage-a");
        let root_b = temp_dir("storage-b");
        let file_a = root_a.join("blob.bin");
        let payload = vec![0xab_u8; 65_536];
        fs::write(&file_a, &payload).unwrap();
        std::os::unix::fs::symlink(&root_a, root_a.join("loop")).unwrap();

        let single = measure_storage(&[root_a.as_path()]).unwrap();
        assert_eq!(single.logical_bytes, 65_536);
        assert!(single.physical_bytes > 0);

        let link_in_b = root_b.join("blob-link.bin");
        fs::hard_link(&file_a, &link_in_b).unwrap();
        let dir_only_b = measure_storage(&[root_b.as_path()]).unwrap();

        let mut tracker = StorageTracker::default();
        let combined = tracker
            .record(&[root_a.as_path(), root_b.as_path()])
            .unwrap();
        assert_eq!(combined.logical_bytes, 131_072);
        let expected_upper = single.physical_bytes + dir_only_b.physical_bytes;
        assert!(
            combined.physical_bytes < expected_upper,
            "hard link across roots was double-counted: combined={} single={} b={}",
            combined.physical_bytes,
            single.physical_bytes,
            dir_only_b.physical_bytes
        );

        let extra = root_a.join("temp.bin");
        fs::write(&extra, vec![0xcd_u8; 65_536]).unwrap();
        let after_extra = tracker
            .record(&[root_a.as_path(), root_b.as_path()])
            .unwrap();
        assert!(after_extra.physical_bytes >= combined.physical_bytes);

        fs::remove_file(&extra).unwrap();
        let report = tracker
            .finish_after_cleanup(&[root_a.as_path(), root_b.as_path()])
            .unwrap();
        assert_eq!(report.peak_physical_bytes, after_extra.physical_bytes);
        assert_eq!(report.post_cleanup_physical_bytes, combined.physical_bytes);

        let missing = root_a.join("does-not-exist");
        assert_eq!(physical_storage_bytes(&[missing.as_path()]).unwrap(), 0);

        let _ = fs::remove_dir_all(&root_a);
        let _ = fs::remove_dir_all(&root_b);
    }

    /// Property: `/proc/<pid>/stat` parsing anchors on the final `)` so spaces and parens in `comm` cannot shift fields.
    /// Seam: [`parse_proc_stat_ticks`].
    /// Oracle: Linux `proc_pid_stat(5)` field numbering (4=`ppid`, 14=`utime`, 15=`stime`, 16=`cutime`, 17=`cstime`).
    /// Fault: reading shifted integers or failing on process names containing spaces or `)`.
    /// Probe: changing `rfind(')')` to `find(')')` fails on `(cargo (test) a b)`.
    #[test]
    fn parse_proc_stat_handles_spaces_and_parentheses_in_comm() {
        let line =
            "1234 (cargo (test) a b) S 42 1 1 0 -1 4194304 10 20 30 40 150 25 300 50 20 0 1 0 999";
        let sample = parse_proc_stat_ticks(line).unwrap();
        assert_eq!(
            sample,
            ProcStatSample {
                ppid: 42,
                utime_ticks: 150,
                stime_ticks: 25,
                cutime_ticks: 300,
                cstime_ticks: 50,
            }
        );
        assert!(parse_proc_stat_ticks("1234 no-paren S 1").is_err());
        assert!(parse_proc_stat_ticks("1234 (short) S 1").is_err());
    }

    /// Property: process-tree CPU is at least self CPU, missing PIDs fail closed, and host `python3` is `CPython`.
    /// Seam: [`self_cpu_time`], [`process_tree_cpu_time`], and [`probe_cpython`].
    /// Oracle: monotonicity `tree >= self` on `/proc` and `SPEC.md` Section 9.1 `CPython` requirement.
    /// Fault: omitting root process ticks, masking missing PIDs, or benchmarking against a non-`CPython` runtime.
    /// Probe: returning `Ok(CpuTime::default())` on missing root PID fails `u32::MAX`.
    #[test]
    fn self_and_tree_cpu_time_and_cpython_probe_succeed() {
        let mine = self_cpu_time().unwrap();
        let tree = process_tree_cpu_time(process::id()).unwrap();
        assert!(tree.total() >= mine.total());
        assert!(process_tree_cpu_time(u32::MAX).is_err());
        let probe = probe_cpython().unwrap();
        assert_eq!(probe.implementation, "CPython");
        assert!(probe.executable.is_file());
    }
}
