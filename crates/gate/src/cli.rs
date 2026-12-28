use std::path::{Path, PathBuf};

use receipt::capability::Capability;

use crate::failure::Failure;
use crate::{
    compare, corpus, docs, fault, measure, pin, reconcile, run, scan_floor, scan_manifests,
    test_row,
};

const USAGE: &str = "usage: gate run [--no-promote | --verify-authority] [--results <directory>] \
<manifest> <stage>.<capability> | gate reconcile [--withdraw-only] [--verify-authority] \
[<stage>.<capability> ...] | gate scan floor|manifests [<root>] \
| gate measure compare|record <stage>|rebaseline <stage> ... \
| gate measure instance-bytes <snapshot> \
| gate corpus reference <manifest> <set> | gate corpus detect [--write] <manifest> \
| gate corpus pin-identity <manifest> | gate docs \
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
        [action, manifest] if !manifest.starts_with('-') => {
            corpus_manifest_command(action, manifest)
        }
        [action, flag, manifest]
            if action == "detect" && flag == "--write" && !manifest.starts_with('-') =>
        {
            corpus::update_capabilities(Path::new(manifest))
        }
        _ => Err(Failure::tool(USAGE)),
    }
}

fn corpus_manifest_command(action: &str, manifest: &str) -> Result<(), Failure> {
    match action {
        "detect" => corpus::verify_capabilities(Path::new(manifest)),
        "pin-identity" => {
            let pin = pin::identity::check(Path::new(manifest))?;
            println!("pin-identity ok {}", pin.digest().to_hex());
            Ok(())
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
    results: Option<PathBuf>,
    operands: Vec<String>,
}

fn results_dir<'a>(args: &mut impl Iterator<Item = &'a str>) -> Result<PathBuf, Failure> {
    let Some(directory) = args.next() else {
        return Err(Failure::tool(USAGE));
    };
    if directory.starts_with('-') {
        return Err(Failure::tool(USAGE));
    }
    Ok(PathBuf::from(directory))
}

fn duplicate_flag(arg: &str, parsed: &RunArgs) -> bool {
    arg == "--no-promote" && parsed.no_promote
        || arg == "--verify-authority" && parsed.verify_authority
        || arg == "--results" && parsed.results.is_some()
}

fn run_args(args: &[String]) -> Result<RunArgs, Failure> {
    let mut parsed = RunArgs::default();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if duplicate_flag(arg, &parsed) {
            return Err(Failure::tool(USAGE));
        }
        match arg {
            "--no-promote" => parsed.no_promote = true,
            "--verify-authority" => parsed.verify_authority = true,
            "--results" => parsed.results = Some(results_dir(&mut args)?),
            flag if flag.starts_with('-') => return Err(Failure::tool(USAGE)),
            _ => parsed.operands.push(arg.to_owned()),
        }
    }
    Ok(parsed)
}

fn run_command(args: &[String]) -> Result<(), Failure> {
    let parsed = run_args(args)?;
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
        results: parsed.results,
    };
    let prepared = run::prepare(&request)?;
    for line in prepared.lines(&request.capability) {
        println!("{line}");
    }
    run::judge(&request, &prepared, pin::current)
}

/// The capabilities to withdraw and whether to verify the authority files.
/// Reconciliation never qualifies or promotes, so `--withdraw-only` adds nothing.
fn reconcile_args(args: &[String]) -> Result<(Vec<Capability>, bool), Failure> {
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
    Ok((withdraw, verify_authority))
}

/// The digest of the packaging line. It is read before any change, so that a
/// bad one changes nothing.
fn packaging_adapter() -> Result<Option<String>, Failure> {
    std::env::var_os("CRABINARY_ADAPTER_PATH")
        .map(|_| compare::adapter_digest())
        .transpose()
}

fn reconcile_command(args: &[String]) -> Result<(), Failure> {
    let (withdraw, verify_authority) = reconcile_args(args)?;
    let request = reconcile::Request {
        root: Path::new("."),
        pin: pin::current()?,
        withdraw,
        verify_authority,
        adapter: packaging_adapter()?,
    };
    for line in reconcile::reconcile(&request)? {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values
            .iter()
            .map(std::string::ToString::to_string)
            .collect()
    }

    #[test]
    fn repeated_results_is_rejected() {
        check_repeated_results_is_rejected();
    }

    fn check_repeated_results_is_rejected() {
        let input = args(&[
            "--results",
            "one",
            "--results",
            "two",
            "manifest",
            "stage.capability",
        ]);
        assert!(run_args(&input).is_err());
    }

    #[test]
    fn repeated_mode_flag_is_rejected() {
        check_repeated_mode_flag_is_rejected();
    }

    fn check_repeated_mode_flag_is_rejected() {
        for flag in ["--no-promote", "--verify-authority"] {
            let input = args(&[flag, flag, "manifest", "stage.capability"]);
            assert!(
                run_args(&input).is_err(),
                "repeated {flag} should be rejected"
            );
        }
    }

    #[test]
    fn missing_or_flaglike_results_value_is_rejected() {
        check_missing_or_flaglike_results_value_is_rejected();
    }

    fn check_missing_or_flaglike_results_value_is_rejected() {
        let input = args(&["--results"]);
        assert!(run_args(&input).is_err());
        let input = args(&["--results", "--no-promote", "manifest", "stage.capability"]);
        assert!(run_args(&input).is_err());
    }

    #[test]
    fn valid_argument_set_is_accepted() {
        check_valid_argument_set_is_accepted();
    }

    fn check_valid_argument_set_is_accepted() {
        let input = args(&[
            "--verify-authority",
            "--results",
            "results",
            "manifest",
            "stage.capability",
        ]);
        let parsed = run_args(&input).expect("valid arguments should parse");
        assert!(!parsed.no_promote);
        assert!(parsed.verify_authority);
        assert_eq!(parsed.results, Some(PathBuf::from("results")));
        assert_eq!(
            parsed.operands,
            vec!["manifest".to_owned(), "stage.capability".to_owned()]
        );
    }
}
