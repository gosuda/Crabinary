//! Internal Cargo runner handoff used after compile validation.

mod verified;

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use platform::fs::{ContainedDirectory, ensure_trusted_temp_parent};

use crate::policy::REMOVED_VARIABLES;
use verified::{
    StageRemap, lookup_verified_target, open_pinned_doctest_target, pin_verified_pathname,
};

pub(crate) const CAPTURE_INVOCATION: &str = "__crabinary_capture_runner";

struct PreparedCommand {
    executable: OsString,
    arg0_override: Option<OsString>,
    args: Vec<OsString>,
    _pinned_file: Option<File>,
    stage_remap: StageRemap,
}

enum ChainOutcome {
    Ready(PreparedCommand),
    Failed,
    Ambiguous,
}

/// Executes the program Cargo selected after the coordinator releases its verification lock.
///
/// # Errors
///
/// Returns an I/O error when spawning or waiting on the target command fails.
pub(crate) fn capture_runner(args: &[OsString]) -> io::Result<u8> {
    if args.len() < 3 {
        return Ok(101);
    }
    let Some(control) = open_trusted_control_dir(&args[0]) else {
        return Ok(101);
    };
    if !wait_for_release(&control) {
        return Ok(101);
    }
    let terminal_stdout = args[1].to_str() == Some("terminal");
    let prepared = match expand_chained_argv(&control, &args[2..]) {
        ChainOutcome::Ready(cmd) => cmd,
        ChainOutcome::Failed => return Ok(101),
        ChainOutcome::Ambiguous => {
            eprintln!(
                "error: several matching instances of `target.'cfg(..)'.runner` in configurations"
            );
            return Ok(101);
        }
    };
    execute_captured(&control, &prepared, terminal_stdout)
}

fn expand_chained_argv(control: &ContainedDirectory, tail: &[OsString]) -> ChainOutcome {
    let Some(head_str) = tail.first().and_then(|val| val.to_str()) else {
        return direct_tail_command(tail);
    };
    if !head_str.starts_with("chain-") {
        return direct_tail_command(tail);
    }
    let (Some(artifact_arg), Ok(bytes)) = (tail.get(1), control.read_private_file(head_str)) else {
        return ChainOutcome::Failed;
    };
    if bytes.starts_with(b"AMBIGUOUS\0") {
        return ChainOutcome::Ambiguous;
    }
    let Some(payload) = bytes.strip_prefix(b"OK\0") else {
        return ChainOutcome::Failed;
    };
    build_chained_command(control, decode_nul_words(payload), artifact_arg, &tail[2..])
}

fn direct_tail_command(tail: &[OsString]) -> ChainOutcome {
    let Some((first, rest)) = tail.split_first() else {
        return ChainOutcome::Failed;
    };
    let Ok(target) = open_pinned_doctest_target(Path::new(first)) else {
        return ChainOutcome::Failed;
    };
    ChainOutcome::Ready(PreparedCommand {
        executable: target.exec_path.into_os_string(),
        arg0_override: Some(first.clone()),
        args: rest.to_vec(),
        _pinned_file: target.pinned_file,
        stage_remap: target.stage_remap,
    })
}

fn build_chained_command(
    control: &ContainedDirectory,
    mut runner_words: Vec<OsString>,
    artifact_arg: &OsString,
    program_args: &[OsString],
) -> ChainOutcome {
    let artifact_path = Path::new(artifact_arg);
    let Ok(target) = lookup_verified_target(control, artifact_path) else {
        return ChainOutcome::Failed;
    };
    if runner_words.is_empty() {
        return ChainOutcome::Ready(PreparedCommand {
            executable: target.exec_path.into_os_string(),
            arg0_override: Some(artifact_arg.clone()),
            args: program_args.to_vec(),
            _pinned_file: target.pinned_file,
            stage_remap: target.stage_remap,
        });
    }
    let Ok(chained_pin) = pin_verified_pathname(artifact_path, target.identity) else {
        return ChainOutcome::Failed;
    };
    let executable = runner_words.remove(0);
    runner_words.push(artifact_arg.clone());
    runner_words.extend_from_slice(program_args);
    ChainOutcome::Ready(PreparedCommand {
        executable,
        arg0_override: None,
        args: runner_words,
        _pinned_file: Some(chained_pin),
        stage_remap: None,
    })
}

pub(crate) fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => pop_or_keep_parent(&mut out),
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn pop_or_keep_parent(out: &mut PathBuf) {
    if out.ends_with(Component::ParentDir) {
        out.push(Component::ParentDir);
        return;
    }
    if !out.pop() && !out.has_root() {
        out.push(Component::ParentDir);
    }
}

fn decode_nul_words(payload: &[u8]) -> Vec<OsString> {
    payload
        .split_inclusive(|&byte| byte == 0)
        .map(|part| part.strip_suffix(&[0]).unwrap_or(part))
        .map(|part| OsString::from(String::from_utf8_lossy(part).into_owned()))
        .collect()
}

fn open_trusted_control_dir(arg: &OsString) -> Option<ContainedDirectory> {
    let raw_path = if arg.to_str() == Some("__crabinary_env_dir") {
        PathBuf::from(std::env::var_os("CRABINARY_CAPTURE_DIR")?)
    } else {
        PathBuf::from(arg)
    };
    let parent = raw_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())?;
    ensure_trusted_temp_parent(parent).ok()?;
    ContainedDirectory::open_existing_private(&raw_path).ok()
}

fn wait_for_release(control: &ContainedDirectory) -> bool {
    let Ok(hold) = control.open_readonly_file("hold") else {
        return false;
    };
    if hold.lock_shared().is_err() {
        return false;
    }
    drop(hold);
    control
        .read_private_file("allow")
        .is_ok_and(|bytes| bytes == b"1")
}

fn execute_captured(
    control: &ContainedDirectory,
    prepared: &PreparedCommand,
    terminal_stdout: bool,
) -> io::Result<u8> {
    let orig_rustc = std::env::var_os("CRABINARY_ORIG_RUSTC");
    let orig_rustdoc = std::env::var_os("CRABINARY_ORIG_RUSTDOC");
    let orig_store = std::env::var_os("CRABINARY_ORIG_STORE");
    let added_path = std::env::var_os("CRABINARY_CAPTURE_PATH_ENTRY");
    let tty_path = std::env::var_os("CRABINARY_CAPTURE_TTY");
    let mut command = Command::new(&prepared.executable);
    if let Some(arg0) = prepared.arg0_override.as_deref() {
        platform::process::set_command_arg0(&mut command, arg0);
    }
    command.args(&prepared.args);
    if terminal_stdout && let Some(stdio) = open_terminal_stdout_stdio(tty_path.as_deref()) {
        command.stdout(stdio);
    }
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    restore_tool_variable(&mut command, "RUSTC", orig_rustc);
    restore_tool_variable(&mut command, "RUSTDOC", orig_rustdoc);
    restore_tool_variable(&mut command, "CRABINARY_STORE", orig_store);
    if let Some(entry) = added_path.as_deref() {
        strip_added_path_entry(&mut command, Path::new(entry));
    }
    if let Some((orig_root, staged_root)) = prepared.stage_remap.as_ref() {
        remap_staged_library_env(&mut command, orig_root, staged_root);
    }
    let mut child = command.spawn()?;
    record_spawned_child(control, child.id());
    let status = child.wait()?;
    Ok(u8::try_from(platform::process::exit_code(status)).unwrap_or(101))
}

fn remap_staged_library_env(command: &mut Command, orig_root: &Path, staged_root: &Path) {
    for var in [
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
    ] {
        let Some(raw) = std::env::var_os(var) else {
            continue;
        };
        let remapped = remap_library_search_entries(&raw, orig_root, staged_root);
        if remapped.is_empty() {
            command.env_remove(var);
        } else if let Ok(joined) = std::env::join_paths(remapped) {
            command.env(var, joined);
        }
    }
}

fn remap_library_search_entries(raw: &OsStr, orig_root: &Path, staged_root: &Path) -> Vec<PathBuf> {
    let cwd = platform::process::working_directory().unwrap_or_default();
    let canon_orig = canonical_or_lexical(orig_root);
    std::env::split_paths(raw)
        .filter_map(|entry| remap_single_library_entry(entry, &cwd, &canon_orig, staged_root))
        .collect()
}

fn remap_single_library_entry(
    entry: PathBuf,
    cwd: &Path,
    canon_orig: &Path,
    staged_root: &Path,
) -> Option<PathBuf> {
    let norm = canonical_or_lexical(&normalize_lexical_path(&cwd.join(&entry)));
    if norm == canon_orig {
        return Some(staged_root.to_path_buf());
    }
    let Ok(rel) = norm.strip_prefix(canon_orig) else {
        return Some(entry);
    };
    if matches!(rel.to_str(), Some("deps" | "examples")) {
        return Some(staged_root.join(rel));
    }
    std::fs::metadata(&norm)
        .is_ok_and(|meta| platform::fs::is_owner_only_writable(&meta))
        .then_some(entry)
}

fn canonical_or_lexical(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = parent.canonicalize()
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
}

fn strip_added_path_entry(command: &mut Command, added: &Path) {
    let Some(current) = std::env::var_os("PATH") else {
        return;
    };
    let mut removed = false;
    let mut kept = Vec::new();
    for entry in std::env::split_paths(&current) {
        if !removed && entry == added {
            removed = true;
            continue;
        }
        kept.push(entry);
    }
    if kept.is_empty() {
        command.env_remove("PATH");
    } else if let Ok(joined) = std::env::join_paths(kept) {
        command.env("PATH", joined);
    }
}

fn restore_tool_variable(command: &mut Command, key: &str, original: Option<OsString>) {
    match original {
        Some(value) => {
            command.env(key, value);
        }
        None => {
            command.env_remove(key);
        }
    }
}

fn open_terminal_stdout_stdio(tty_hint: Option<&OsStr>) -> Option<Stdio> {
    if let Some(path) = tty_hint.filter(|val| !val.is_empty())
        && let Ok(file) = File::options().write(true).open(Path::new(path))
    {
        return Some(Stdio::from(file));
    }
    #[cfg(unix)]
    {
        File::options()
            .write(true)
            .open("/dev/tty")
            .ok()
            .map(Stdio::from)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn record_spawned_child(control: &ContainedDirectory, pid: u32) {
    let Ok(Some(start)) = platform::process::start_token(pid) else {
        return;
    };
    let line = format!("{pid} {start}\n");
    let _ = control.append_private_file("children", line.as_bytes());
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::decode_nul_words;

    fn check_decode_nul_words_preserves_empty_arguments() {
        assert_eq!(decode_nul_words(b""), Vec::<OsString>::new());
        assert_eq!(decode_nul_words(b"\0"), vec![OsString::new()]);
        assert_eq!(
            decode_nul_words(b"./tools/wrap\0\0--flag\0\0"),
            vec![
                OsString::from("./tools/wrap"),
                OsString::new(),
                OsString::from("--flag"),
                OsString::new(),
            ]
        );
    }

    #[test]
    fn nul_word_decoder_preserves_empty_runner_arguments() {
        check_decode_nul_words_preserves_empty_arguments();
    }
}
