//! The `crab` command.
#![deny(unsafe_code)]

mod authority_host;
#[cfg(test)]
mod binding_inputs;
mod cargo;
mod cli;
mod policy;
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
    if std::env::var_os("CRABINARY_ROLE") == Some(OsString::from("compiler")) {
        return Ok(role::run(args));
    }
    let pin = Pin::new(Digest::from_hex(PIN_DIGEST).map_err(io::Error::other)?);
    match cli::parse(args) {
        cli::Invocation::Help => {
            print!("{}", cli::HELP);
            Ok(0)
        }
        cli::Invocation::Doctor => doctor(pin),
        cli::Invocation::Cargo => {
            let environment_target = std::env::var_os("CARGO_BUILD_TARGET");
            let requested =
                cargo::requested_compilation_targets(args, environment_target.as_deref());
            if let Some(target) = requested.iter().find(|target| !cargo::matrix_row(target)) {
                return foreign_target(pin, args, target);
            }
            let targets = if requested.is_empty() {
                vec![platform::host::HOST_TRIPLE.to_owned()]
            } else {
                requested
            };
            if let Some(target) = targets.iter().find(|target| {
                !platform::readiness::target_stdlib_present(
                    &platform::host::pin_directory(),
                    target,
                )
            }) {
                return target_standard_library_missing(pin, args, target);
            }
            let policy = policy_snapshot(pin, &targets);
            cargo::run(args, policy.as_deref())
        }
        cli::Invocation::Refuse(refusal) => {
            receipt_line(&refusal.command, &args[refusal.words..], pin).map(|line| {
                eprint!("{}{line}", refusal.diagnostic());
                refusal.exit_code()
            })
        }
    }
}

/// The pre-effect refusal of a compilation target outside the D61 matrix.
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

/// The pre-effect typed error of a matrix target without standard-library evidence.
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

/// The expected bindings from the rows that `build.rs` generated.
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

/// The policy snapshot computed from the live grants, if they parse.
fn policy_snapshot(pin: Pin, targets: &[String]) -> Option<String> {
    let expected = expected_bindings(EXPECTED, targets).ok()?;
    let grants = Grant::parse(GRANTS, &pin, &expected).ok()?;
    let authority = platform::fs::authority_directory();
    policy::compute(authority.as_deref(), &grants).ok()
}

/// Runs `doctor`: 0 without a finding, 1 with one (D50).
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

/// The receipt line of a command that ran no unit and wrote no receipt file.
/// It discovers no project: the invocation directory stands for the workspace.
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
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use receipt::canonical;
    use receipt::capability::Capability;
    use receipt::digest::Digest;
    use receipt::grant::{BOOTSTRAP_TARGET, Binding, Grant, GrantTable};
    use receipt::keys::Pin;

    use super::{CORPUS_DIGEST, PIN_DIGEST, binding_inputs, expected_bindings};

    const CAPABILITY: &str = "generate.core";

    /// A corpus tree with one population of `generate.core`, removed on drop.
    struct Corpus(PathBuf);

    impl Corpus {
        fn new(name: &str, epochs: &str) -> Corpus {
            let directory = format!("crabinary-binding-{name}-{}", std::process::id());
            let corpus = Corpus(std::env::temp_dir().join(directory));
            std::fs::create_dir_all(corpus.0.join("population")).unwrap();
            corpus.write("manifest.json", r#"{"cases":[]}"#);
            corpus.write("epochs.json", epochs);
            corpus.write("stage_versions.json", r#"{"generate":"0.1.0"}"#);
            corpus.write("population/generate.core.json", r#"{"cases":[]}"#);
            corpus
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).unwrap();
        }

        /// The grants that a table of one row gets from this tree on the bootstrap target.
        fn grants(&self, binding: &Binding) -> usize {
            self.grants_on(binding, BOOTSTRAP_TARGET)
        }

        /// The grants that a table of one row gets from this tree on `target`.
        fn grants_on(&self, binding: &Binding, target: &str) -> usize {
            let inputs = binding_inputs::read(&self.0).unwrap();
            let generated = binding_inputs::bootstrap_rows(&inputs.rows, pin()).unwrap();
            let rows: Vec<_> = generated
                .iter()
                .map(|row| (row.0.as_str(), row.1, row.2.as_str(), row.3))
                .collect();
            let expected = expected_bindings(&rows, &[target]).unwrap();
            let rows = BTreeMap::from([(capability(), binding.clone())]);
            let table = GrantTable::new(rows).to_vec().unwrap();
            Grant::parse(&table, &pin(), &expected).unwrap().len()
        }
    }

    impl Drop for Corpus {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pin() -> Pin {
        Pin::new(Digest::from_hex(PIN_DIGEST).unwrap())
    }

    fn capability() -> Capability {
        CAPABILITY.parse().unwrap()
    }

    fn digest(json: &str) -> Digest {
        canonical::digest_json(json.as_bytes()).unwrap()
    }

    /// The binding that the fresh tree of `Corpus::new` expects.
    fn binding(corpus: &str, population: &str, version: &str, epoch: u64) -> Binding {
        let (corpus, population) = (digest(corpus), digest(population));
        Binding::new(
            pin(),
            BOOTSTRAP_TARGET.to_owned(),
            corpus,
            population,
            version.to_owned(),
            epoch,
        )
    }

    fn current() -> Binding {
        binding(r#"{"cases":[]}"#, r#"{"cases":[]}"#, "0.1.0", 1)
    }

    #[test]
    fn an_absent_epoch_entry_gives_epoch_one_and_no_grant() {
        check_an_absent_epoch_entry_gives_epoch_one_and_no_grant();
    }

    fn check_an_absent_epoch_entry_gives_epoch_one_and_no_grant() {
        let corpus = Corpus::new("prospective", "{}");
        let inputs = binding_inputs::read(&corpus.0).unwrap();
        let generated = binding_inputs::bootstrap_rows(&inputs.rows, pin()).unwrap();
        let rows: Vec<_> = generated
            .iter()
            .map(|row| (row.0.as_str(), row.1, row.2.as_str(), row.3))
            .collect();
        let expected = expected_bindings(&rows, &[BOOTSTRAP_TARGET]).unwrap();
        assert_eq!(inputs.corpus, Some(digest(r#"{"cases":[]}"#)));
        assert_eq!(
            expected.get(&capability(), BOOTSTRAP_TARGET),
            Some((&current(), false))
        );
        assert_eq!(corpus.grants(&current()), 0);
        assert_eq!(std::fs::read(corpus.0.join("epochs.json")).unwrap(), b"{}");
    }

    #[test]
    fn a_row_of_another_value_gets_no_grant() {
        check_a_row_of_another_value_gets_no_grant();
    }

    fn check_a_row_of_another_value_gets_no_grant() {
        let corpus = Corpus::new("values", r#"{"generate.core":1}"#);
        assert_eq!(corpus.grants(&current()), 1);
        let (same, other) = (r#"{"cases":[]}"#, r#"{"cases":[1]}"#);
        for stale in [
            binding(other, same, "0.1.0", 1),
            binding(same, other, "0.1.0", 1),
            binding(same, same, "0.2.0", 1),
            binding(same, same, "0.1.0", 2),
            Binding::new(
                pin(),
                "aarch64-unknown-linux-gnu".to_owned(),
                digest(same),
                digest(same),
                "0.1.0".to_owned(),
                1,
            ),
        ] {
            assert_eq!(corpus.grants(&stale), 0, "{stale:?}");
        }
    }

    #[test]
    fn bootstrap_evidence_gives_no_authority_to_another_target() {
        check_bootstrap_evidence_gives_no_authority_to_another_target();
    }

    fn check_bootstrap_evidence_gives_no_authority_to_another_target() {
        let corpus = Corpus::new("targets", r#"{"generate.core":1}"#);
        let x86 = current();
        let arm = Binding::new(
            pin(),
            "aarch64-unknown-linux-gnu".to_owned(),
            digest(r#"{"cases":[]}"#),
            digest(r#"{"cases":[]}"#),
            "0.1.0".to_owned(),
            1,
        );
        assert_eq!(corpus.grants(&x86), 1);
        assert_eq!(corpus.grants(&arm), 0);
        assert_eq!(corpus.grants_on(&x86, "aarch64-unknown-linux-gnu"), 0);
        assert_eq!(corpus.grants_on(&arm, "aarch64-unknown-linux-gnu"), 0);
    }

    #[test]
    fn a_changed_population_voids_the_old_row() {
        check_a_changed_population_voids_the_old_row();
    }

    fn check_a_changed_population_voids_the_old_row() {
        let corpus = Corpus::new("changed", r#"{"generate.core":1}"#);
        assert_eq!(corpus.grants(&current()), 1);
        corpus.write("population/generate.core.json", r#"{"cases":[1]}"#);
        assert_eq!(corpus.grants(&current()), 0);
    }

    fn jq_digest(path: &Path) -> String {
        let script = "jq -jcS . \"$0\" | sha256sum";
        let output = Command::new("sh").args(["-c", script]).arg(path).output();
        let output = output.unwrap().stdout;
        String::from_utf8_lossy(&output[..64]).into_owned()
    }

    #[test]
    fn the_build_digests_are_those_of_the_jq_bytes() {
        check_the_build_digests_are_those_of_the_jq_bytes();
    }

    fn check_the_build_digests_are_those_of_the_jq_bytes() {
        let gate = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gate");
        let fixture = gate.join("cases/population_digest/generate.core.json");
        let corpus = Corpus::new("fixture", "{}");
        let copy = corpus.0.join("population/generate.core.json");
        std::fs::copy(&fixture, copy).unwrap();
        let rows = binding_inputs::read(&corpus.0).unwrap().rows;
        let population = Digest::from_hex(&jq_digest(&fixture)).unwrap();
        assert_eq!(rows[0].1, digest(r#"{"cases":[]}"#));
        assert_eq!(rows[0].2, population);
        assert_eq!(rows[0].3, "0.1.0");
        assert_eq!(rows[0].4, 1);
        assert!(!rows[0].5);
        let manifest = jq_digest(&gate.join("corpus/manifest.json"));
        assert_eq!(CORPUS_DIGEST, Some(manifest.as_str()));
    }
}
