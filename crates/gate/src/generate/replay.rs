//! Forced candidate replay of `Kind::Crate` Cargo cases (D20, D51).
//!
//! Records the compiler invocations of one reference-only pinned Cargo build,
//! then replays each candidate unit as a direct child of `gate` in dependency
//! order with a fresh candidate descriptor and private output directory.

mod execute;
pub(crate) mod record;
mod redirect;
#[cfg(test)]
mod tests;
mod units;

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::corpus::output::Build;
use crate::corpus::package::Package;
use crate::corpus::run::INHERITED;
use crate::failure::Failure;
use crate::generate::comment::{Comment, comment};
use crate::generate::execution::Tools;
use crate::generate::process::{Scratch, outcome as process_outcome, run_full};
use crate::manifest::Case;
use crate::run::{Lane, Outcome, OutcomeKind};

use self::execute::run_build_tests;
use self::record::{RECORD_ENV, RecordedInvocation, decode_recorded_path, load_recorded};
use self::redirect::{ReplayMap, redirect_args, redirect_env};
use self::units::{
    MatchedUnit, match_candidate_units, record_unit_outputs, remap_build_for_replay,
};

const CONTROL: [&str; 8] = [
    RECORD_ENV,
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_REQUEST_POLICY",
    "CRABINARY_ADAPTER_COPY",
];

/// Runs one reference-only pinned Cargo build and tests, then replays all
/// candidate compiler units directly under `ProductCode` with `candidate_line`.
pub(crate) fn observe_crate_pair(
    tools: &Tools,
    corpus_dir: &Path,
    case: &Case,
    candidate_line: &[u8],
) -> Result<(Outcome, Outcome), Failure> {
    let scratch = Scratch::new(&case.id)?;
    let package = unpack_case(corpus_dir, case, &scratch.0)?;
    let record_dir = scratch.0.join("recorded");
    let ref_build = build_reference(
        tools,
        corpus_dir,
        &package,
        &scratch.0,
        &record_dir,
        &case.id,
    )?;
    let invocations = load_recorded(&record_dir)?;
    let units = match_candidate_units(&ref_build, &invocations, &package.root)?;
    let target_dir = scratch.0.join("target");
    let reference = run_reference_tests(tools, &package, &ref_build, &target_dir, &case.id)?;
    let candidate = replay_candidate(
        tools,
        &package,
        &ref_build,
        &units,
        &scratch.0,
        candidate_line,
    )?;
    Ok((reference, candidate))
}

fn unpack_case(corpus_dir: &Path, case: &Case, scratch: &Path) -> Result<Package, Failure> {
    let archive = corpus_dir.join(&case.path);
    let lock_rel = case
        .lock
        .as_deref()
        .ok_or_else(|| Failure::tool(format!("case {}: missing lockfile", case.id)))?;
    let lock = corpus_dir.join(lock_rel);
    let stem = archive
        .file_stem()
        .ok_or_else(|| Failure::at(&archive, "no file name"))?;
    let mut tar = Command::new("tar");
    tar.arg("-xzf").arg(&archive).arg("-C").arg(scratch);
    let (status, _, stderr) = run_full(&mut tar, None)?;
    if !status.success() {
        return Err(Failure::at(
            &archive,
            String::from_utf8_lossy(&stderr).into_owned(),
        ));
    }
    let root = scratch.join(stem);
    std::fs::copy(&lock, root.join("Cargo.lock")).map_err(|error| Failure::at(&lock, error))?;
    Package::open(root)
}

fn build_reference(
    tools: &Tools,
    corpus_dir: &Path,
    package: &Package,
    scratch: &Path,
    record_dir: &Path,
    case_id: &str,
) -> Result<Build, Failure> {
    let vendor_dir = resolve_vendor_dir(corpus_dir)?;
    let vendor = sonic_rs::to_string(&vendor_dir.display().to_string())
        .map_err(|error| Failure::at(&vendor_dir, error))?;
    let gate_exe = platform::process::current_executable()
        .map_err(|error| Failure::tool(format!("own executable: {error}")))?;
    std::fs::create_dir_all(record_dir).map_err(|error| Failure::at(record_dir, error))?;
    let mut command = Command::new(platform::artifact::toolchain_executable(
        tools.pin(),
        "cargo",
    ));
    configure_reference_cargo(
        &mut command,
        tools.pin(),
        package,
        scratch,
        &vendor,
        &gate_exe,
        record_dir,
    );
    let (status, stdout, stderr) = run_full(&mut command, None)?;
    if !status.success() {
        return Err(Failure::tool(format!(
            "case {case_id}: reference Cargo build failed: {}",
            String::from_utf8_lossy(&stderr)
        )));
    }
    Build::parse(&String::from_utf8_lossy(&stdout))
}

fn resolve_vendor_dir(corpus_dir: &Path) -> Result<PathBuf, Failure> {
    let vendor = corpus_dir.join("vendor");
    if !vendor.is_dir() {
        return Err(Failure::at(&vendor, "the vendored corpus is absent"));
    }
    vendor
        .canonicalize()
        .map_err(|error| Failure::at(&vendor, error))
}

fn configure_reference_cargo(
    command: &mut Command,
    pin: &Path,
    package: &Package,
    scratch: &Path,
    vendor: &str,
    gate_exe: &Path,
    record_dir: &Path,
) {
    command
        .args(["test", "--no-run", "--locked", "--offline", "-j", "1"])
        .arg("--message-format=json")
        .args(["--config", "source.crates-io.replace-with=\"corpus\""])
        .arg("--config")
        .arg(format!("source.corpus.directory={vendor}"))
        .current_dir(&package.root)
        .env("CARGO_HOME", scratch.join("home"))
        .env("CARGO_TARGET_DIR", scratch.join("target"))
        .env(
            "RUSTC",
            platform::artifact::toolchain_executable(pin, "rustc"),
        )
        .env(
            "RUSTDOC",
            platform::artifact::toolchain_executable(pin, "rustdoc"),
        )
        .env("RUSTC_WRAPPER", gate_exe)
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env(RECORD_ENV, record_dir);
    for name in INHERITED {
        command.env_remove(name);
    }
    for name in &CONTROL[1..] {
        command.env_remove(name);
    }
}

fn run_reference_tests(
    tools: &Tools,
    package: &Package,
    build: &Build,
    target_dir: &Path,
    case_id: &str,
) -> Result<Outcome, Failure> {
    let observed = run_build_tests(
        tools.pin(),
        package,
        build,
        target_dir,
        &[],
        Lane::ReferenceCode,
    )?;
    if observed.kind != OutcomeKind::Ok || observed.exit_status != 0 {
        return Err(Failure::tool(format!(
            "case {case_id}: the reference rejects the crate: {}",
            observed.stdout
        )));
    }
    Ok(observed)
}

fn replay_candidate(
    tools: &Tools,
    package: &Package,
    ref_build: &Build,
    units: &[MatchedUnit<'_>],
    scratch: &Path,
    candidate_line: &[u8],
) -> Result<Outcome, Failure> {
    let mut map = ReplayMap::default();
    let store_dir = scratch.join("replay-store");
    for (index, unit) in units.iter().enumerate() {
        let priv_dir = scratch.join("replay").join(format!("unit_{index}"));
        std::fs::create_dir_all(&priv_dir).map_err(|error| Failure::at(&priv_dir, error))?;
        let unit_outcome = replay_one_unit(
            tools.role(),
            unit.invocation,
            &priv_dir,
            &store_dir,
            &map,
            candidate_line,
        )?;
        if unit_outcome.kind != OutcomeKind::Ok {
            return Ok(unit_outcome);
        }
        record_unit_outputs(&mut map, unit.invocation, unit.artifact, &priv_dir);
    }
    let (cand_build, extra_dirs) = remap_build_for_replay(ref_build, &map);
    run_build_tests(
        tools.pin(),
        package,
        &cand_build,
        &scratch.join("target"),
        &extra_dirs,
        Lane::ProductCode,
    )
}

fn replay_one_unit(
    role: &Path,
    invocation: &RecordedInvocation,
    priv_dir: &Path,
    store_dir: &Path,
    map: &ReplayMap,
    candidate_line: &[u8],
) -> Result<Outcome, Failure> {
    let cwd = decode_recorded_path(&invocation.cwd)?;
    let (args, needs_codegen) = redirect_args(&invocation.args, priv_dir, map)?;
    let env = redirect_env(&invocation.env, map)?;
    let mut command = Command::new(role);
    command.current_dir(&cwd).env_clear().envs(env).args(&args);
    for name in CONTROL {
        command.env_remove(name);
    }
    let store = platform::fs::store_directory().unwrap_or_else(|| store_dir.to_path_buf());
    command
        .env("CRABINARY_STORE", store)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_FORCE_LANE", "ProductCode")
        .env("CRABINARY_CANDIDATE_FD", "0");
    let (status, _, stderr) = run_full(&mut command, Some(candidate_line))?;
    let mut observed = process_outcome(
        status,
        Lane::ProductCode,
        String::from_utf8_lossy(&stderr).into_owned(),
    );
    check_product_comment(&mut observed, needs_codegen, priv_dir)?;
    Ok(observed)
}

fn check_product_comment(
    observed: &mut Outcome,
    needs_codegen: bool,
    priv_dir: &Path,
) -> Result<(), Failure> {
    if observed.kind == OutcomeKind::Ok && needs_codegen && comment(priv_dir)? != Comment::Product {
        observed.kind = OutcomeKind::Fallback;
    }
    Ok(())
}
