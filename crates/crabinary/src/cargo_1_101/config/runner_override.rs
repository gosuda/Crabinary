//! Pinned Cargo 1.101.0 `--config target.<triple>.runner=...` override synthesis for gated runtime execution.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::runner::{ResolvedRunner, configured_runner_for_target};
use crate::cargo_1_101::cargo_option_scan_len;

#[cfg(not(unix))]
const WINDOWS_LAUNCHER_NAME: &str = "crab-capture-gate.exe";

/// Version-independent inputs supplied by the coordinator when synthesizing Cargo runner overrides.
pub(crate) struct CaptureRunnerRequest<'a> {
    pub(crate) cargo_args: &'a [OsString],
    pub(crate) targets: &'a [String],
    pub(crate) crab_executable: &'a Path,
    pub(crate) capture_invocation: &'a str,
    pub(crate) env_dir_sentinel: &'a str,
    pub(crate) terminal_stdout: bool,
    pub(crate) launcher_stage_dir: &'a Path,
    pub(crate) cwd: Option<&'a Path>,
    pub(crate) cargo_home: Option<&'a Path>,
}

/// Synthesized Cargo CLI arguments, per-slot resolved runner chains, and launcher environment patches.
#[derive(Default)]
pub(crate) struct SynthesizedCaptureArgs {
    pub(crate) cargo_args: Vec<OsString>,
    pub(crate) chains: Vec<(usize, ResolvedRunner)>,
    pub(crate) capture_bin_env: Option<String>,
    pub(crate) prepended_path_dir: Option<PathBuf>,
    pub(crate) has_user_runner: bool,
}

/// Synthesizes pinned Cargo 1.101.0 `--config target.<triple>.runner=...` arguments preserving string-vs-array compatibility.
pub(crate) fn synthesize_capture_runner_args(
    req: &CaptureRunnerRequest<'_>,
) -> io::Result<SynthesizedCaptureArgs> {
    let mode = if req.terminal_stdout {
        "terminal"
    } else {
        "pipe"
    };
    let triples = deduplicated_targets(req.targets);
    let mut injected = Vec::with_capacity(triples.len() * 2);
    let mut out = SynthesizedCaptureArgs::default();
    for (slot, triple) in triples.iter().enumerate() {
        let resolved = lookup_user_runner(req.cargo_args, triple, req.cwd, req.cargo_home);
        if matches!(&resolved, ResolvedRunner::Selected { words, .. } if !words.is_empty()) {
            out.has_user_runner = true;
        }
        let string_toml = matches!(
            resolved,
            ResolvedRunner::Selected {
                exact_string_toml: true,
                ..
            }
        );
        let chain_id = format!("chain-{slot}");
        let assignment = format_runner_config(req, triple, mode, &chain_id, string_toml, &mut out)?;
        out.chains.push((slot, resolved));
        injected.push(OsString::from("--config"));
        injected.push(OsString::from(assignment));
    }
    let mut full_args = req.cargo_args.to_vec();
    let insert_at = cargo_option_scan_len(&full_args);
    full_args.splice(insert_at..insert_at, injected);
    out.cargo_args = full_args;
    Ok(out)
}

fn lookup_user_runner(
    cargo_args: &[OsString],
    triple: &str,
    cwd: Option<&Path>,
    cargo_home: Option<&Path>,
) -> ResolvedRunner {
    let (Some(dir), Some(home)) = (cwd, cargo_home) else {
        return ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        };
    };
    configured_runner_for_target(cargo_args, triple, dir, home).unwrap_or(
        ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        },
    )
}

fn deduplicated_targets(targets: &[String]) -> Vec<String> {
    if targets.is_empty() {
        return vec![platform::host::HOST_TRIPLE.to_owned()];
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(targets.len());
    for target in targets {
        if seen.insert(target.clone()) {
            out.push(target.clone());
        }
    }
    out
}

fn format_runner_config(
    req: &CaptureRunnerRequest<'_>,
    triple: &str,
    mode: &str,
    chain_id: &str,
    string_toml: bool,
    out: &mut SynthesizedCaptureArgs,
) -> io::Result<String> {
    if string_toml {
        let joined = string_runner_command(req, mode, chain_id, out)?;
        return Ok(format!("target.{triple}.runner={}", toml_string(&joined)));
    }
    let crab_str = req.crab_executable.to_string_lossy();
    let items = [
        toml_string(&crab_str),
        toml_string(req.capture_invocation),
        toml_string(req.env_dir_sentinel),
        toml_string(mode),
        toml_string(chain_id),
    ];
    Ok(format!("target.{triple}.runner=[{}]", items.join(",")))
}

fn string_runner_command(
    req: &CaptureRunnerRequest<'_>,
    mode: &str,
    chain_id: &str,
    out: &mut SynthesizedCaptureArgs,
) -> io::Result<String> {
    let crab_str = req.crab_executable.to_string_lossy();
    if !crab_str.chars().any(char::is_whitespace) {
        return Ok([
            crab_str.as_ref(),
            req.capture_invocation,
            req.env_dir_sentinel,
            mode,
            chain_id,
        ]
        .join(" "));
    }
    spaced_string_runner_command(req, &crab_str, mode, chain_id, out)
}

#[cfg(unix)]
fn spaced_string_runner_command(
    req: &CaptureRunnerRequest<'_>,
    crab_str: &str,
    mode: &str,
    chain_id: &str,
    out: &mut SynthesizedCaptureArgs,
) -> io::Result<String> {
    let _ = req.launcher_stage_dir;
    let delim = [':', ',', '@', '%', '+', '=', '~', '\x1f']
        .into_iter()
        .find(|&ch| !crab_str.contains(ch))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "crab path contains all shell field delimiters",
            )
        })?;
    out.capture_bin_env = Some(format!("exec{delim}{crab_str}{delim}"));
    Ok(format!(
        "/bin/sh -fc IFS={delim};$CRABINARY_CAPTURE_BIN\"$@\" sh {} {} {mode} {chain_id}",
        req.capture_invocation, req.env_dir_sentinel
    ))
}

#[cfg(not(unix))]
fn spaced_string_runner_command(
    req: &CaptureRunnerRequest<'_>,
    crab_str: &str,
    mode: &str,
    chain_id: &str,
    out: &mut SynthesizedCaptureArgs,
) -> io::Result<String> {
    let _ = crab_str;
    let dst = req.launcher_stage_dir.join(WINDOWS_LAUNCHER_NAME);
    if !dst.exists() {
        std::fs::hard_link(req.crab_executable, &dst)
            .or_else(|_| std::fs::copy(req.crab_executable, &dst).map(|_| ()))?;
    }
    let dst_str = dst.to_string_lossy();
    let head = if dst_str.chars().any(char::is_whitespace) {
        out.prepended_path_dir = Some(req.launcher_stage_dir.to_path_buf());
        WINDOWS_LAUNCHER_NAME
    } else {
        dst_str.as_ref()
    };
    Ok([
        head,
        req.capture_invocation,
        req.env_dir_sentinel,
        mode,
        chain_id,
    ]
    .join(" "))
}

fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04X}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
