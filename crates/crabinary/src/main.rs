//! The `crab` command.
#![deny(unsafe_code)]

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
use receipt::grant::{ExpectedBindings, Grant};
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
        cli::Invocation::Version => role::pinned_version(args),
        cli::Invocation::Doctor => doctor(pin),
        cli::Invocation::Cargo => Ok(cargo::run(args, policy_snapshot(pin).as_deref(), pin)),
        cli::Invocation::Refuse(refusal) => {
            receipt_line(&refusal.command, &args[refusal.words..], pin).map(|line| {
                eprint!("{}{line}", refusal.diagnostic());
                refusal.exit_code()
            })
        }
    }
}

/// The expected bindings from the rows that `build.rs` generated.
fn expected_bindings(rows: &[(&str, &str, bool)]) -> io::Result<ExpectedBindings> {
    let mut explicit = BTreeMap::new();
    let mut prospective = BTreeMap::new();
    for (capability, binding, entry) in rows {
        let capability: Capability = capability.parse().map_err(io::Error::other)?;
        let binding = canonical::from_slice(binding.as_bytes()).map_err(io::Error::other)?;
        let map = if *entry {
            &mut explicit
        } else {
            &mut prospective
        };
        map.insert(capability, binding);
    }
    Ok(ExpectedBindings::new(explicit).with_prospective(prospective))
}

/// The shipped grants, parsed against the pin.
pub(crate) fn live_grants(pin: Pin) -> io::Result<Vec<Grant>> {
    let expected = expected_bindings(EXPECTED)?;
    Grant::parse(GRANTS, &pin, &expected).map_err(io::Error::other)
}

/// The policy snapshot computed from the live grants, if they parse.
pub(crate) fn policy_snapshot(pin: Pin) -> Option<String> {
    let grants = live_grants(pin).ok()?;
    policy::compute(&grants).ok()
}

/// Runs `doctor`: 0 without a finding, 1 with one (D50).
fn doctor(pin: Pin) -> io::Result<u8> {
    let expected = expected_bindings(EXPECTED)?;
    let grants = Grant::parse(GRANTS, &pin, &expected).map_err(io::Error::other)?;
    let table = canonical::from_slice(GRANTS).map_err(io::Error::other)?;
    let effective = receipt::revoke::lookup(&grants).effective;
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
    let cwd = std::env::current_dir()?;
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
    use receipt::grant::{Binding, Grant, GrantTable};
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

        /// The grants that a table of one row gets from this tree.
        fn grants(&self, binding: &Binding) -> usize {
            let inputs = binding_inputs::read(&self.0, pin()).unwrap();
            let rows: Vec<(&str, &str, bool)> = inputs
                .rows
                .iter()
                .map(|row| (row.0.as_str(), row.1.as_str(), row.2))
                .collect();
            let expected = expected_bindings(&rows).unwrap();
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
        Binding::new(pin(), corpus, population, version.to_owned(), epoch)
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
        let inputs = binding_inputs::read(&corpus.0, pin()).unwrap();
        let row = &inputs.rows[0];
        let expected = expected_bindings(&[(&row.0, &row.1, row.2)]).unwrap();
        assert_eq!(inputs.corpus, Some(digest(r#"{"cases":[]}"#)));
        assert_eq!(expected.get(&capability()), Some((&current(), false)));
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
        ] {
            assert_eq!(corpus.grants(&stale), 0, "{stale:?}");
        }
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
        let rows = binding_inputs::read(&corpus.0, pin()).unwrap().rows;
        let binding: Binding = canonical::from_slice(rows[0].1.as_bytes()).unwrap();
        let population = Digest::from_hex(&jq_digest(&fixture)).unwrap();
        let expected = Binding::new(
            pin(),
            digest(r#"{"cases":[]}"#),
            population,
            "0.1.0".to_owned(),
            1,
        );
        assert_eq!(binding, expected);
        let manifest = jq_digest(&gate.join("corpus/manifest.json"));
        assert_eq!(CORPUS_DIGEST, Some(manifest.as_str()));
    }
}
