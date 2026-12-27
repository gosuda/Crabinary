//! The `crab` command.
#![deny(unsafe_code)]

mod authority_host;
#[cfg(test)]
mod binding_inputs;
mod cargo;
mod cargo_1_101;
mod cli;
mod compiler_1_101;
mod policy;
mod receipt_io;
mod role;
mod command {
    pub mod doctor;
}

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

use receipt::canonical;
use receipt::capability::{Capability, Uses};
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, ExpectedBindings, Grant};
use receipt::keys::Pin;
use receipt::receipt::{Receipt, ReceiptId};
use receipt::request::{CommandRequest, RequestDigest};
use receipt::snapshot::Saved;

/// The shipped grant table (D40).
const GRANTS: &[u8] = include_bytes!("../grants.json");

include!(concat!(env!("OUT_DIR"), "/binding.rs"));

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let status = run(&args);
    ExitCode::from(status.unwrap_or_else(|error| {
        eprintln!("crab: EffectFailed: effect failed: {error}");
        101
    }))
}

fn run(args: &[OsString]) -> io::Result<u8> {
    if let Some(status) = internal_role(args)? {
        return Ok(status);
    }
    let pin = Pin::new(Digest::from_hex(PIN_DIGEST).map_err(io::Error::other)?);
    match cli::parse(args) {
        cli::Invocation::Help => {
            print!("{}", cli::HELP);
            Ok(0)
        }
        cli::Invocation::Doctor => doctor(pin),
        cli::Invocation::Cargo => cargo_invocation(pin, args),
        cli::Invocation::Refuse(refusal) => {
            receipt_line(&refusal.command, &args[refusal.words..], pin).map(|line| {
                eprint!("{}{line}", refusal.diagnostic());
                refusal.exit_code()
            })
        }
    }
}

fn internal_role(args: &[OsString]) -> io::Result<Option<u8>> {
    if args.first().and_then(|arg| arg.to_str()) == Some(cargo::CAPTURE_INVOCATION) {
        return cargo::capture_runner(&args[1..]).map(Some);
    }
    if std::env::var_os("CRABINARY_ROLE") == Some(OsString::from("compiler")) {
        return compiler_role(args).map(Some);
    }
    if std::env::var_os("CRABINARY_RUSTDOC_REAL").is_some() {
        return cargo::rustdoc_proxy(args).map(Some);
    }
    Ok(None)
}

fn compiler_role(args: &[OsString]) -> io::Result<u8> {
    if std::env::var_os("CRABINARY_RUSTDOC_REAL").is_some()
        && args
            .iter()
            .any(|arg| arg.to_str() == Some("--test-run-directory"))
    {
        return cargo::rustdoc_proxy(args);
    }
    Ok(role::run(args))
}

fn cargo_invocation(pin: Pin, args: &[OsString]) -> io::Result<u8> {
    let environment_target = cargo::cargo_build_target();
    let requested = cargo::requested_compilation_targets(args, environment_target.as_deref())?;
    if let Some(target) = requested.iter().find(|target| !cargo::matrix_row(target)) {
        return foreign_target(pin, args, target);
    }
    let targets = if requested.is_empty() {
        vec![platform::host::HOST_TRIPLE.to_owned()]
    } else {
        requested
    };
    if let Some(target) = targets.iter().find(|target| {
        !platform::readiness::target_stdlib_present(&platform::host::pin_directory(), target)
    }) {
        return target_standard_library_missing(pin, args, target);
    }
    let grants = parsed_grants_for_targets(pin, &targets);
    cargo::run(
        pin,
        &grants,
        args,
        targets.len() == 1 && targets[0] == platform::host::HOST_TRIPLE,
    )
}

fn foreign_target(pin: Pin, args: &[OsString], target: &str) -> io::Result<u8> {
    let command = args[0].to_string_lossy();
    receipt_line(&command, &args[1..], pin).map(|line| {
        eprint!(
            "crab: ForeignTarget: {} is outside the compilation-target matrix: use a target triple of the D61 matrix\n{line}",
            cli::escaped(target)
        );
        101
    })
}

fn target_standard_library_missing(pin: Pin, args: &[OsString], target: &str) -> io::Result<u8> {
    let command = args[0].to_string_lossy();
    receipt_line(&command, &args[1..], pin).map(|line| {
        eprint!(
            "crab: TargetPrerequisiteMissing: {} is missing target standard library: install rust-std for {} in the pinned toolchain\n{line}",
            cli::escaped(target),
            cli::escaped(target),
        );
        101
    })
}

fn expected_bindings(
    rows: &[(&str, &str, &str, bool)],
    targets: &[impl AsRef<str>],
) -> io::Result<ExpectedBindings> {
    let mut explicit = Vec::new();
    let mut prospective = Vec::new();
    for (capability, row_target, binding, entry) in rows {
        if !targets.iter().any(|target| target.as_ref() == *row_target) {
            continue;
        }
        let capability: Capability = capability.parse().map_err(io::Error::other)?;
        let binding = canonical::from_slice(binding.as_bytes()).map_err(io::Error::other)?;
        if *entry {
            explicit.push((capability, binding));
        } else {
            prospective.push((capability, binding));
        }
    }
    Ok(ExpectedBindings::new(explicit).with_prospective(prospective))
}

fn parsed_grants_for_targets(pin: Pin, targets: &[impl AsRef<str>]) -> Vec<Grant> {
    let Ok(expected) = expected_bindings(EXPECTED, targets) else {
        return Vec::new();
    };
    Grant::parse(GRANTS, &pin, &expected).unwrap_or_default()
}

pub(crate) fn live_grants_lookup_for_target(pin: Pin, target: &str) -> (Vec<Grant>, bool) {
    let grants = parsed_grants_for_targets(pin, &[target]);
    let authority = platform::fs::authority_directory();
    let lookup = receipt::revoke::lookup_in(
        authority.as_deref(),
        &grants,
        &authority_host::PLATFORM_AUTHORITY_HOST,
    );
    let failed_closed =
        authority.is_none() || lookup.revocations_digest == Digest::of(b"unreadable");
    (lookup.effective, failed_closed)
}

fn doctor(pin: Pin) -> io::Result<u8> {
    let bootstrap_target = [BOOTSTRAP_TARGET];
    let expected = expected_bindings(EXPECTED, &bootstrap_target)?;
    let grants = Grant::parse(GRANTS, &pin, &expected).map_err(io::Error::other)?;
    let table = canonical::from_slice(GRANTS).map_err(io::Error::other)?;
    let authority = platform::fs::authority_directory();
    let effective = receipt::revoke::lookup_in(
        authority.as_deref(),
        &grants,
        &authority_host::PLATFORM_AUTHORITY_HOST,
    )
    .effective;
    let report = command::doctor::run(&table, &grants, &effective);
    let line = receipt_line("doctor", &[], pin)?;
    print!("{}", report.stdout);
    let status = report.failed.map_or(0, |label| {
        eprintln!("crab: doctor: pin check failed: {label}");
        1
    });
    eprint!("{line}");
    Ok(status)
}

fn receipt_line(command: &str, args: &[OsString], pin: Pin) -> io::Result<String> {
    let cwd = platform::process::working_directory()?;
    let request_digest = RequestDigest::of(&CommandRequest {
        command,
        args,
        cwd: &cwd,
        workspace: &cwd,
        target_dir: &cwd.join("target"),
        profile: "",
        pin,
    })?;
    let receipt = Receipt::<Saved>::new(
        ReceiptId::Command { request_digest },
        Vec::new(),
        None,
        Uses::default(),
        pin,
        Vec::new(),
        BTreeMap::new(),
    );
    let line = canonical::to_line(&receipt).map_err(io::Error::other)?;
    String::from_utf8(line).map_err(io::Error::other)
}

#[cfg(test)]
mod tests;
