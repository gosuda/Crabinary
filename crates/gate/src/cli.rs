use std::path::{Path, PathBuf};

use receipt::capability::Capability;

use crate::failure::Failure;
use crate::{
    corpus, docs, fault, measure, pin, reconcile, run, scan_floor, scan_manifests, test_row,
};

const USAGE: &str = "usage: gate run [--no-promote | --verify-authority] [--results <directory>] \
<manifest> <stage>.<capability> | gate reconcile [--withdraw-only] [--verify-authority] \
[<stage>.<capability> ...] | gate scan floor|manifests [<root>] \
| gate measure compare|record <stage>|rebaseline <stage> ... \
| gate corpus reference <manifest> <set> | gate docs \
| gate fault <case-slug> [<state>] | gate test-row";

pub(crate) fn dispatch(args: &[String]) -> Result<(), Failure> {
    match args.split_first() {
        Some((command, rest)) if command == "run" => run_command(rest),
        Some((command, rest)) if command == "reconcile" => reconcile_command(rest),
        Some((command, rest)) if command == "scan" => scan_command(rest),
        Some((command, rest)) if command == "measure" => measure::dispatch(rest),
        Some((command, rest)) if command == "corpus" => corpus_command(rest),
        Some((command, rest)) if command == "docs" => docs::command(rest),
        Some((command, rest)) if command == "fault" => fault::command(rest),
        Some((command, rest)) if command == "test-row" => test_row::command(rest),
        _ => Err(Failure::tool(USAGE)),
    }
}

fn corpus_command(args: &[String]) -> Result<(), Failure> {
    match args {
        [action, manifest, set] if action == "reference" => {
            corpus::reference(Path::new(manifest), set)
        }
        _ => Err(Failure::tool(USAGE)),
    }
}

fn scan_command(args: &[String]) -> Result<(), Failure> {
    match args.split_first() {
        Some((scan, rest)) if scan == "floor" => scan_floor::command(rest),
        Some((scan, rest)) if scan == "manifests" => scan_manifests::command(rest),
        _ => Err(Failure::tool(USAGE)),
    }
}

fn capability(text: &str) -> Result<Capability, Failure> {
    text.parse()
        .map_err(|error| Failure::tool(format!("{text}: {error}")))
}

#[derive(Debug, Default)]
struct RunArgs {
    no_promote: bool,
    verify_authority: bool,
    results: bool,
    operands: Vec<String>,
}

fn run_args(args: &[String]) -> Result<RunArgs, Failure> {
    let mut parsed = RunArgs::default();
    for arg in args {
        match arg.as_str() {
            "--no-promote" => parsed.no_promote = true,
            "--verify-authority" => parsed.verify_authority = true,
            "--results" => parsed.results = true,
            flag if flag.starts_with('-') => return Err(Failure::tool(USAGE)),
            _ => parsed.operands.push(arg.clone()),
        }
    }
    Ok(parsed)
}

fn run_command(args: &[String]) -> Result<(), Failure> {
    let parsed = run_args(args)?;
    if parsed.results {
        return Err(Failure::tool("--results is not implemented before S1"));
    }
    let mode = match (parsed.no_promote, parsed.verify_authority) {
        (true, true) => return Err(Failure::tool(USAGE)),
        (true, false) => run::Mode::NoPromote,
        (false, true) => run::Mode::VerifyAuthority,
        (false, false) => run::Mode::Promote,
    };
    let [manifest, name] = parsed.operands.as_slice() else {
        return Err(Failure::tool(USAGE));
    };
    let request = run::Request {
        root: Path::new("."),
        manifest: PathBuf::from(manifest),
        capability: capability(name)?,
        mode,
    };
    let prepared = run::prepare(&request)?;
    for line in prepared.lines(&request.capability) {
        println!("{line}");
    }
    run::judge(&request, &prepared, pin::current)
}

/// Reconciliation never qualifies or promotes, so `--withdraw-only` adds nothing.
fn reconcile_command(args: &[String]) -> Result<(), Failure> {
    let mut withdraw = Vec::new();
    let mut verify_authority = false;
    for arg in args {
        match arg.as_str() {
            "--withdraw-only" => {}
            "--verify-authority" => verify_authority = true,
            flag if flag.starts_with('-') => return Err(Failure::tool(USAGE)),
            name => withdraw.push(capability(name)?),
        }
    }
    let request = reconcile::Request {
        root: Path::new("."),
        pin: pin::current()?,
        withdraw,
        verify_authority,
    };
    for line in reconcile::reconcile(&request)? {
        println!("{line}");
    }
    Ok(())
}
