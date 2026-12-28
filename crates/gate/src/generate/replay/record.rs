//! Recording wrapper for the reference-only pinned Cargo run of a `Kind::Crate`
//! gate case (D51).

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use receipt::canonical;
use serde::{Deserialize, Serialize};

use crate::failure::{Failure, read};

pub(crate) const RECORD_ENV: &str = "CRABINARY_GATE_RECORD_DIR";

const STRIPPED_ENV: [&str; 11] = [
    RECORD_ENV,
    "CARGO_MAKEFLAGS",
    "MAKEFLAGS",
    "MFLAGS",
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_REQUEST_POLICY",
    "CRABINARY_ADAPTER_COPY",
];

#[derive(Debug, Deserialize)]
struct ArtifactNotification {
    #[serde(rename = "$message_type", default)]
    message_type: String,
    #[serde(default)]
    artifact: String,
}

/// Recorded arguments, working directory, environment and input/output paths of
/// one compiler invocation of a reference Cargo run (D51).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct RecordedInvocation {
    pub(super) args: Vec<Vec<u8>>,
    pub(super) cwd: Vec<u8>,
    pub(super) env: Vec<(Vec<u8>, Vec<u8>)>,
    pub(super) inputs: Vec<Vec<u8>>,
    pub(super) outputs: Vec<Vec<u8>>,
    pub(super) out_dir: Option<Vec<u8>>,
}

pub(super) fn encode_os(value: &OsStr) -> Vec<u8> {
    platform::fs::encode_path(Path::new(value))
}

pub(super) fn decode_os(bytes: &[u8]) -> Result<OsString, Failure> {
    platform::fs::decode_path(bytes)
        .map(PathBuf::into_os_string)
        .ok_or_else(|| Failure::tool("corrupt recorded OS string"))
}

pub(super) fn decode_recorded_path(bytes: &[u8]) -> Result<PathBuf, Failure> {
    platform::fs::decode_path(bytes).ok_or_else(|| Failure::tool("corrupt recorded path"))
}

/// Intercepts a `RUSTC_WRAPPER` launch during a reference Cargo build when
/// `CRABINARY_GATE_RECORD_DIR` is set.
pub(crate) fn maybe_record_wrapper() -> Option<ExitCode> {
    let directory = std::env::var_os(RECORD_ENV)?;
    let status = match run_wrapper(Path::new(&directory)) {
        Ok(code) => u8::try_from(code.clamp(0, 255)).unwrap_or(1),
        Err(failure) => {
            let _ = writeln!(io::stderr(), "gate: {}", failure.message);
            failure.code
        }
    };
    Some(ExitCode::from(status))
}

fn run_wrapper(record_dir: &Path) -> Result<i32, Failure> {
    let all_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some((compiler, compiler_args)) = all_args.split_first() else {
        return Err(Failure::tool("missing wrapped compiler path"));
    };
    let mut command = Command::new(compiler);
    command
        .args(compiler_args)
        .env_remove(RECORD_ENV)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = command
        .output()
        .map_err(|error| Failure::at(Path::new(compiler), error))?;
    io::stdout()
        .write_all(&output.stdout)
        .map_err(|error| Failure::tool(error.to_string()))?;
    io::stderr()
        .write_all(&output.stderr)
        .map_err(|error| Failure::tool(error.to_string()))?;
    if output.status.success() && !is_probe(compiler_args) {
        persist_invocation(record_dir, compiler_args, &output.stderr)?;
    }
    Ok(platform::process::exit_code(output.status))
}

pub(super) fn is_probe(args: &[OsString]) -> bool {
    if args.is_empty() {
        return true;
    }
    for (index, arg) in args.iter().enumerate() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if is_probe_token(text, args.get(index + 1)) {
            return true;
        }
    }
    false
}

fn is_probe_token(text: &str, next: Option<&OsString>) -> bool {
    if matches!(text, "-vV" | "-V" | "--version" | "-" | "--print") || text.starts_with("--print=")
    {
        return true;
    }
    text == "--crate-name" && next.and_then(|val| val.to_str()) == Some("___")
}

fn persist_invocation(
    record_dir: &Path,
    compiler_args: &[OsString],
    stderr: &[u8],
) -> Result<(), Failure> {
    let cwd = platform::process::working_directory()
        .map_err(|error| Failure::tool(format!("working directory: {error}")))?;
    let scanned = scan_paths(compiler_args);
    let outputs = collect_outputs(stderr, scanned.explicit_out);
    let record = RecordedInvocation {
        args: compiler_args.iter().map(|arg| encode_os(arg)).collect(),
        cwd: platform::fs::encode_path(&cwd),
        env: capture_env(),
        inputs: scanned.inputs,
        outputs,
        out_dir: scanned.out_dir,
    };
    let bytes = canonical::to_vec(&record).map_err(|error| Failure::tool(error.to_string()))?;
    write_numbered(record_dir, &bytes)
}

fn capture_env() -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = std::env::vars_os()
        .filter(|(key, _)| {
            !key.to_str()
                .is_some_and(|name| STRIPPED_ENV.contains(&name))
        })
        .map(|(key, value)| (encode_os(&key), encode_os(&value)))
        .collect();
    entries.sort();
    entries
}

#[derive(Default)]
pub(super) struct ScannedPaths {
    pub(super) inputs: Vec<Vec<u8>>,
    pub(super) out_dir: Option<Vec<u8>>,
    pub(super) explicit_out: Option<Vec<u8>>,
}

pub(super) fn scan_paths(args: &[OsString]) -> ScannedPaths {
    let mut scanned = ScannedPaths::default();
    let mut index = 0;
    while index < args.len() {
        index += classify_arg(&args[index], args.get(index + 1), &mut scanned);
    }
    scanned
}

fn classify_arg(current: &OsString, next: Option<&OsString>, scanned: &mut ScannedPaths) -> usize {
    let Some(text) = current.to_str() else {
        return 1;
    };
    if let Some(consumed) = output_flag(text, next, scanned) {
        return consumed;
    }
    if let Some(consumed) = input_flag(text, next, &mut scanned.inputs) {
        return consumed;
    }
    if !text.starts_with('-') && Path::new(text).extension().is_some_and(|ext| ext == "rs") {
        scanned.inputs.push(encode_os(current));
    }
    1
}

fn output_flag(text: &str, next: Option<&OsString>, scanned: &mut ScannedPaths) -> Option<usize> {
    if let Some(rest) = text.strip_prefix("--out-dir=") {
        scanned.out_dir = Some(encode_os(OsStr::new(rest)));
        return Some(1);
    }
    if text == "--out-dir" {
        scanned.out_dir = next.map(|val| encode_os(val));
        return Some(2);
    }
    if text == "-o" {
        scanned.explicit_out = next.map(|val| encode_os(val));
        return Some(2);
    }
    None
}

fn input_flag(text: &str, next: Option<&OsString>, inputs: &mut Vec<Vec<u8>>) -> Option<usize> {
    if matches!(
        text,
        "--crate-name"
            | "--crate-type"
            | "--edition"
            | "--cfg"
            | "--check-cfg"
            | "--cap-lints"
            | "-C"
            | "--codegen"
            | "-A"
            | "-W"
            | "-D"
            | "-F"
            | "-l"
    ) {
        return Some(2);
    }
    if let Some(spec) = text.strip_prefix("--extern=") {
        record_extern_input(spec, inputs);
        return Some(1);
    }
    if text == "--extern" {
        if let Some(spec) = next.and_then(|val| val.to_str()) {
            record_extern_input(spec, inputs);
        }
        return Some(2);
    }
    record_search_input(text, next, inputs)
}

fn record_extern_input(spec: &str, inputs: &mut Vec<Vec<u8>>) {
    if let Some((_, path)) = spec.split_once('=')
        && !path.is_empty()
    {
        inputs.push(encode_os(OsStr::new(path)));
    }
}

fn record_search_input(
    text: &str,
    next: Option<&OsString>,
    inputs: &mut Vec<Vec<u8>>,
) -> Option<usize> {
    if text == "-L" {
        if let Some(spec) = next.and_then(|val| val.to_str()) {
            inputs.push(encode_os(OsStr::new(search_dir(spec))));
        }
        return Some(2);
    }
    if let Some(spec) = text.strip_prefix("-L")
        && !spec.is_empty()
    {
        inputs.push(encode_os(OsStr::new(search_dir(spec))));
        return Some(1);
    }
    None
}

pub(super) fn search_dir(spec: &str) -> &str {
    match spec.split_once('=') {
        Some(("dependency" | "crate" | "native" | "framework" | "all", dir)) => dir,
        _ => spec,
    }
}

fn collect_outputs(stderr: &[u8], explicit_out: Option<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut outputs = Vec::new();
    if let Some(path) = explicit_out {
        outputs.push(path);
    }
    for line in String::from_utf8_lossy(stderr).lines() {
        if !line.starts_with('{') {
            continue;
        }
        if let Ok(note) = sonic_rs::from_str::<ArtifactNotification>(line)
            && note.message_type == "artifact"
            && !note.artifact.is_empty()
        {
            outputs.push(encode_os(OsStr::new(&note.artifact)));
        }
    }
    outputs.sort();
    outputs.dedup();
    outputs
}

fn write_numbered(record_dir: &Path, bytes: &[u8]) -> Result<(), Failure> {
    fs::create_dir_all(record_dir).map_err(|error| Failure::at(record_dir, error))?;
    for sequence in 0u32..100_000 {
        let path = record_dir.join(format!("{sequence:06}.json"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                return file
                    .write_all(bytes)
                    .map_err(|error| Failure::at(&path, error));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Failure::at(&path, error)),
        }
    }
    Err(Failure::at(record_dir, "too many recorded invocations"))
}

pub(super) fn load_recorded(record_dir: &Path) -> Result<Vec<RecordedInvocation>, Failure> {
    let mut files: Vec<PathBuf> = fs::read_dir(record_dir)
        .map_err(|error| Failure::at(record_dir, error))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::at(record_dir, error))?
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| canonical::from_slice(&read(path)?).map_err(|error| Failure::at(path, error)))
        .collect()
}
