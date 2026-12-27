//! Cargo `--config target.<triple>.runner=...` override synthesis for capture gating.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::Path;

use super::super::request::CargoRequest;
use super::capture::{CaptureControl, RunnerEnvPatch, string_runner_command};
use crate::cargo_1_101::{self, ResolvedRunner};

pub(super) fn capture_cargo_args(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    terminal_mode: bool,
) -> io::Result<(Vec<OsString>, RunnerEnvPatch)> {
    let mut out = req.cargo_args.clone();
    let mode = if terminal_mode { "terminal" } else { "pipe" };
    let (injected, patch) = build_runner_overrides(req, crab, control, mode)?;
    let insert_at = cargo_1_101::cargo_option_scan_len(&out);
    out.splice(insert_at..insert_at, injected);
    Ok((out, patch))
}

fn build_runner_overrides(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    mode: &str,
) -> io::Result<(Vec<OsString>, RunnerEnvPatch)> {
    let cwd = platform::process::working_directory().ok();
    let cargo_home = platform::artifact::cargo_home().ok();
    let triples = deduplicated_targets(&req.targets);
    let mut out = Vec::with_capacity(triples.len() * 2);
    let mut patch = RunnerEnvPatch::default();
    for (slot, triple) in triples.iter().enumerate() {
        let resolved = lookup_user_runner(
            &req.cargo_args,
            triple,
            cwd.as_deref(),
            cargo_home.as_deref(),
        );
        if matches!(&resolved, ResolvedRunner::Selected { words, .. } if !words.is_empty()) {
            patch.has_user_runner = true;
        }
        let string_toml = matches!(
            resolved,
            ResolvedRunner::Selected {
                exact_string_toml: true,
                ..
            }
        );
        let chain_id = control.write_chain_spec(slot, &resolved)?;
        let assignment = format_runner_config(
            triple,
            crab,
            control,
            mode,
            &chain_id,
            string_toml,
            &mut patch,
        )?;
        out.push(OsString::from("--config"));
        out.push(OsString::from(assignment));
    }
    Ok((out, patch))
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
    cargo_1_101::configured_runner_for_target(cargo_args, triple, dir, home).unwrap_or(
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
    triple: &str,
    crab: &Path,
    control: &CaptureControl,
    mode: &str,
    chain_id: &str,
    string_toml: bool,
    patch: &mut RunnerEnvPatch,
) -> io::Result<String> {
    if string_toml {
        let joined = string_runner_command(control, crab, mode, chain_id, patch)?;
        return Ok(format!("target.{triple}.runner={}", toml_string(&joined)));
    }
    let crab_str = crab.to_string_lossy();
    let items = [
        toml_string(&crab_str),
        toml_string(crate::cargo::CAPTURE_INVOCATION),
        toml_string("__crabinary_env_dir"),
        toml_string(mode),
        toml_string(chain_id),
    ];
    Ok(format!("target.{triple}.runner=[{}]", items.join(",")))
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
