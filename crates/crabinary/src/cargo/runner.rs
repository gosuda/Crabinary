//! Internal Cargo runner handoff used after compile validation.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use super::REMOVED_VARIABLES;

pub(crate) const CAPTURE_INVOCATION: &str = "__crabinary_capture_runner";

struct PreparedCommand {
    executable: OsString,
    arg0_override: Option<OsString>,
    args: Vec<OsString>,
    _pinned_file: Option<File>,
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
    let Some(control_dir) = resolve_control_dir(&args[0]) else {
        return Ok(101);
    };
    if !wait_for_release(&control_dir) {
        return Ok(101);
    }
    let terminal_stdout = args[1].to_str() == Some("terminal");
    let prepared = match expand_chained_argv(&control_dir, &args[2..]) {
        ChainOutcome::Ready(cmd) => cmd,
        ChainOutcome::Failed => return Ok(101),
        ChainOutcome::Ambiguous => {
            eprintln!(
                "error: several matching instances of `target.'cfg(..)'.runner` in configurations"
            );
            return Ok(101);
        }
    };
    execute_captured(&control_dir, &prepared, terminal_stdout)
}

fn expand_chained_argv(control_dir: &Path, tail: &[OsString]) -> ChainOutcome {
    let Some(head_str) = tail.first().and_then(|val| val.to_str()) else {
        return direct_tail_command(tail);
    };
    if !head_str.starts_with("chain-") {
        return direct_tail_command(tail);
    }
    let (Some(artifact_arg), Ok(bytes)) = (tail.get(1), fs::read(control_dir.join(head_str)))
    else {
        return ChainOutcome::Failed;
    };
    if bytes.starts_with(b"AMBIGUOUS\0") {
        return ChainOutcome::Ambiguous;
    }
    let Some(payload) = bytes.strip_prefix(b"OK\0") else {
        return ChainOutcome::Failed;
    };
    build_chained_command(
        control_dir,
        decode_nul_words(payload),
        artifact_arg,
        &tail[2..],
    )
}

fn direct_tail_command(tail: &[OsString]) -> ChainOutcome {
    let Some((first, rest)) = tail.split_first() else {
        return ChainOutcome::Failed;
    };
    let (executable, arg0_override, pinned) = match open_pinned_doctest_target(Path::new(first)) {
        Ok((Some(fd_path), file)) => (fd_path.into_os_string(), Some(first.clone()), file),
        Ok((None, file)) => (first.clone(), None, file),
        Err(()) => return ChainOutcome::Failed,
    };
    ChainOutcome::Ready(PreparedCommand {
        executable,
        arg0_override,
        args: rest.to_vec(),
        _pinned_file: pinned,
    })
}

fn build_chained_command(
    control_dir: &Path,
    mut runner_words: Vec<OsString>,
    artifact_arg: &OsString,
    program_args: &[OsString],
) -> ChainOutcome {
    let artifact_path = Path::new(artifact_arg);
    let Ok((verified_fd, pinned)) = lookup_verified_descriptor(control_dir, artifact_path) else {
        return ChainOutcome::Failed;
    };
    if runner_words.is_empty() {
        let (executable, arg0_override) = match verified_fd {
            Some(fd_path) => (fd_path.into_os_string(), Some(artifact_arg.clone())),
            None => (artifact_arg.clone(), None),
        };
        return ChainOutcome::Ready(PreparedCommand {
            executable,
            arg0_override,
            args: program_args.to_vec(),
            _pinned_file: pinned,
        });
    }
    let Ok(chained_pin) = pin_verified_pathname_for_runner(artifact_path, verified_fd.as_deref())
    else {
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
    })
}

fn pin_verified_pathname_for_runner(
    artifact_path: &Path,
    verified_fd: Option<&Path>,
) -> Result<File, ()> {
    let file = platform::fs::open_library(artifact_path).map_err(|_| ())?;
    let current_meta = file.metadata().map_err(|_| ())?;
    platform::fs::ensure_trusted_artifact(artifact_path, &current_meta).map_err(|_| ())?;
    if let Some(fd_path) = verified_fd {
        let pinned_meta = fs::metadata(fd_path).map_err(|_| ())?;
        let current_id = platform::artifact::file_identity(&current_meta).map_err(|_| ())?;
        let pinned_id = platform::artifact::file_identity(&pinned_meta).map_err(|_| ())?;
        if current_id != pinned_id {
            return Err(());
        }
    }
    Ok(file)
}

fn lookup_verified_descriptor(
    control_dir: &Path,
    artifact_path: &Path,
) -> Result<(Option<PathBuf>, Option<File>), ()> {
    let table_path = control_dir.join("verified-execs");
    if !table_path.exists() {
        return Ok((None, None));
    }
    let bytes = fs::read(&table_path).map_err(|_| ())?;
    let entries = parse_verified_table(&bytes).ok_or(())?;
    if let Some(fd_path) = resolve_verified_entry(&entries, artifact_path) {
        return Ok((Some(fd_path), None));
    }
    if std::env::var_os("CRABINARY_RUSTDOC_DOCTEST").as_deref() == Some(OsStr::new("1")) {
        return open_pinned_doctest_target(artifact_path);
    }
    Err(())
}

fn open_pinned_doctest_target(artifact_path: &Path) -> Result<(Option<PathBuf>, Option<File>), ()> {
    if std::env::var_os("CRABINARY_RUSTDOC_DOCTEST").as_deref() != Some(OsStr::new("1")) {
        return Ok((None, None));
    }
    let file = platform::fs::open_library(artifact_path).map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    platform::fs::ensure_trusted_artifact(artifact_path, &meta).map_err(|_| ())?;
    let pid = platform::process::current_process_id();
    match platform::process::process_descriptor_path(pid, &file) {
        Ok(fd_path) => Ok((Some(fd_path), Some(file))),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => Ok((None, Some(file))),
        Err(_) => Err(()),
    }
}

fn parse_verified_table(bytes: &[u8]) -> Option<Vec<(PathBuf, PathBuf)>> {
    let mut rest = bytes.strip_prefix(b"VEXEC1\0")?;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (key, after_key) = read_length_prefixed_path(rest)?;
        let (val, after_val) = read_length_prefixed_path(after_key)?;
        out.push((key, val));
        rest = after_val;
    }
    Some(out)
}

fn read_length_prefixed_path(bytes: &[u8]) -> Option<(PathBuf, &[u8])> {
    let (len_bytes, tail) = bytes.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_le_bytes(*len_bytes)).ok()?;
    if tail.len() < len {
        return None;
    }
    let (raw_path, rest) = tail.split_at(len);
    Some((platform::fs::decode_path(raw_path)?, rest))
}

fn resolve_verified_entry(entries: &[(PathBuf, PathBuf)], artifact_path: &Path) -> Option<PathBuf> {
    let cwd = platform::process::working_directory().ok()?;
    let lexical = normalize_lexical_path(&cwd.join(artifact_path));
    if let Some((_, fd_path)) = entries.iter().find(|(key, _)| key == &lexical) {
        return Some(fd_path.clone());
    }
    let (parent, name) = (lexical.parent()?, lexical.file_name()?);
    let canon = parent.canonicalize().ok()?.join(name);
    entries
        .iter()
        .find(|(key, _)| key == &canon)
        .map(|(_, fd_path)| fd_path.clone())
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

fn resolve_control_dir(arg: &OsString) -> Option<PathBuf> {
    if arg.to_str() == Some("__crabinary_env_dir") {
        return std::env::var_os("CRABINARY_CAPTURE_DIR").map(PathBuf::from);
    }
    Some(PathBuf::from(arg))
}

fn wait_for_release(control_dir: &Path) -> bool {
    let Ok(hold) = File::open(control_dir.join("hold")) else {
        return false;
    };
    if hold.lock_shared().is_err() {
        return false;
    }
    drop(hold);
    control_dir.join("allow").is_file()
}

fn execute_captured(
    control_dir: &Path,
    prepared: &PreparedCommand,
    terminal_stdout: bool,
) -> io::Result<u8> {
    let orig_rustc = std::env::var_os("CRABINARY_ORIG_RUSTC");
    let orig_rustdoc = std::env::var_os("CRABINARY_ORIG_RUSTDOC");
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
    if let Some(entry) = added_path.as_deref() {
        strip_added_path_entry(&mut command, Path::new(entry));
    }
    let mut child = command.spawn()?;
    record_spawned_child(control_dir, child.id());
    let status = child.wait()?;
    Ok(u8::try_from(platform::process::exit_code(status)).unwrap_or(101))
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

fn record_spawned_child(control_dir: &Path, pid: u32) {
    let Ok(Some(start)) = platform::process::start_token(pid) else {
        return;
    };
    if let Ok(mut file) = File::options()
        .create(true)
        .append(true)
        .open(control_dir.join("children"))
    {
        let _ = writeln!(file, "{pid} {start}");
    }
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
