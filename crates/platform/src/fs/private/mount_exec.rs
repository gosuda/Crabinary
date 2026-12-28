//! Filesystem execution-capability checks across host mounts.

use std::path::Path;

/// Reports whether the filesystem backing `dir` (or its closest existing ancestor) permits executing binaries.
#[must_use]
pub fn directory_allows_execution(dir: &Path) -> bool {
    let Some(existing) = longest_existing_ancestor(dir) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    return linux_path_allows_execution(existing);
    #[cfg(not(target_os = "linux"))]
    existing.is_dir()
}

fn longest_existing_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|candidate| !candidate.as_os_str().is_empty() && candidate.exists())
}

#[cfg(target_os = "linux")]
fn linux_path_allows_execution(existing: &Path) -> bool {
    let Ok(canonical) = existing.canonicalize() else {
        return false;
    };
    let Ok(mountinfo) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return true;
    };
    mountinfo_allows_execution(&canonical, &mountinfo)
}

#[cfg(target_os = "linux")]
fn mountinfo_allows_execution(canonical: &Path, mountinfo: &str) -> bool {
    let mut best_depth = 0_usize;
    let mut best_opts: Option<&str> = None;
    for line in mountinfo.lines() {
        let mut fields = line.split_whitespace();
        let (Some(raw_mp), Some(opts)) = (fields.nth(4), fields.next()) else {
            continue;
        };
        let mp = unescape_mount_path(raw_mp);
        let mp_path = Path::new(&mp);
        let depth = mp_path.components().count();
        if canonical.starts_with(mp_path) && depth >= best_depth {
            best_depth = depth;
            best_opts = Some(opts);
        }
    }
    best_opts.is_none_or(|opts| !opts.split(',').any(|opt| matches!(opt, "noexec" | "ro")))
}

#[cfg(target_os = "linux")]
fn unescape_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}
