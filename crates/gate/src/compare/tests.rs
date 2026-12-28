use std::path::{Path, PathBuf};

use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::failure::Failure;
use crate::fixture::Scratch;
use crate::manifest::{Case, Exclusion, Kind, Manifest, listed};
use crate::run::{Lane, Outcome, OutcomeKind, Pair};
use crate::run::{Mode, Request, judge, prepare};

const CAPABILITY: &str = "generate.core";
const COMMITTED: &str = "crates/crabinary/grants.json";

fn outcome(lane: &str, exit_status: i32, stdout: &str) -> String {
    format!(
        r#"{{"exit_status":{exit_status},"kind":"ok","lane":"{lane}","panic":null,"stdout":"{stdout}"}}"#
    )
}

/// A fixture of an optional real-crate case and `generated` generated cases.
struct Fixture<'a> {
    directory: &'a str,
    real_crate: bool,
    generated: u32,
    exclusion: Option<Exclusion>,
    candidate: String,
}

impl<'a> Fixture<'a> {
    /// The smallest population that earns a pass, with an agreeing candidate.
    fn full(directory: &'a str) -> Fixture<'a> {
        Fixture {
            directory,
            real_crate: true,
            generated: 20,
            exclusion: None,
            candidate: outcome("ProductCode", 0, ""),
        }
    }
}

/// The first non-excluded crate case of the capability in the shipped corpus,
/// and the directory that holds its files.
fn corpus_crate() -> (PathBuf, Case) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/manifest.json");
    let manifest = Manifest::load(&path).expect("the shipped corpus manifest loads");
    let directory = manifest.directory().to_path_buf();
    let case = manifest
        .cases
        .into_values()
        .find(is_qualifying_crate)
        .expect("the corpus has a qualifying crate case");
    (directory, case)
}

fn is_qualifying_crate(case: &Case) -> bool {
    let named = |name: &receipt::capability::Capability| String::from(name.clone()) == CAPABILITY;
    case.kind == Kind::Crate && case.exclusion.is_none() && case.capabilities.iter().any(named)
}

/// Copies the listed file `name` of the corpus below `target`.
fn copy(corpus: &Path, target: &Path, name: &str, digest: Digest) {
    let bytes = listed(corpus, name, digest).expect("the corpus file has its listed digest");
    let path = target.join(name);
    let parent = path.parent().expect("a copied file has a parent");
    std::fs::create_dir_all(parent).expect("the scratch directory is writable");
    std::fs::write(path, bytes).expect("the scratch directory is writable");
}

fn json<T: serde::Serialize>(value: &T) -> String {
    sonic_rs::to_string(value).expect("a manifest record serializes")
}

/// The manifest record, population member and outcome pair of one case.
fn entry(scratch: &Scratch, fixture: &Fixture<'_>, id: &str, record: String) -> [String; 3] {
    let Fixture {
        directory,
        exclusion,
        candidate,
        ..
    } = fixture;
    let listed = |name: &str, bytes: &str| {
        let digest = scratch.write(&format!("{directory}{name}"), bytes).to_hex();
        format!(r#"{{"digest":"{digest}","path":"{name}"}}"#)
    };
    let reference = listed("reference.json", &outcome("ReferenceCode", 0, ""));
    let candidate = listed("candidate.json", candidate);
    let exclusion = json(exclusion);
    [
        record,
        format!(r#"{{"exclusion":{exclusion},"id":"{id}"}}"#),
        format!(r#""{id}":{{"candidate":{candidate},"reference":{reference}}}"#),
    ]
}

/// The real-crate case, with its corpus id, files, digests and capabilities.
fn crate_case(scratch: &Scratch, fixture: &Fixture<'_>) -> [String; 3] {
    let (corpus, mut case) = corpus_crate();
    let target = scratch.path().join(fixture.directory);
    copy(&corpus, &target, &case.path, case.digest);
    let lock = case.lock.as_deref().zip(case.lock_digest);
    let (lock, digest) = lock.expect("a qualifying crate case has a lock");
    copy(&corpus, &target, lock, digest);
    case.exclusion = fixture.exclusion;
    entry(scratch, fixture, &case.id, json(&case))
}

fn generated_case(scratch: &Scratch, fixture: &Fixture<'_>, seed: u32) -> [String; 3] {
    let directory = fixture.directory;
    let id = format!("generated/{seed}.rs");
    let digest = scratch.write(&format!("{directory}{id}"), &id).to_hex();
    let exclusion = json(&fixture.exclusion);
    let record = format!(
        r#"{{"capabilities":["{CAPABILITY}"],"digest":"{digest}","exclusion":{exclusion},"id":"{id}","kind":"generated","path":"{id}"}}"#
    );
    entry(scratch, fixture, &id, record)
}

fn write_fixture(scratch: &Scratch, fixture: &Fixture<'_>) {
    let directory = fixture.directory;
    let real = fixture.real_crate.then(|| crate_case(scratch, fixture));
    let generated = (0..fixture.generated).map(|seed| generated_case(scratch, fixture, seed));
    let cases: Vec<[String; 3]> = real.into_iter().chain(generated).collect();
    let column = |index: usize| {
        let values: Vec<&str> = cases.iter().map(|case| case[index].as_str()).collect();
        values.join(",")
    };
    let manifest = format!(
        r#"{{"cases":[{}],"outcomes":{{{}}}}}"#,
        column(0),
        column(2)
    );
    scratch.write(&format!("{directory}manifest.json"), &manifest);
    let population = format!(
        r#"{{"capability":"{CAPABILITY}","cases":[{}],"kind":"population","version":1}}"#,
        column(1)
    );
    scratch.write(
        &format!("{directory}population/{CAPABILITY}.json"),
        &population,
    );
}

fn run(scratch: &Scratch, directory: &str, mode: Mode, pin: &str) -> Result<(), Failure> {
    let request = Request {
        root: scratch.path(),
        manifest: scratch.path().join(directory).join("manifest.json"),
        capability: CAPABILITY.parse().unwrap(),
        mode,
        results: None,
    };
    let prepared = prepare(&request)?;
    judge(&request, &prepared, || {
        Ok(Pin::new(Digest::of(pin.as_bytes())))
    })
}

fn exists(scratch: &Scratch, name: &str) -> bool {
    scratch.path().join(name).exists()
}

#[test]
fn a_population_below_the_minimum_earns_no_pass() {
    check_a_population_below_the_minimum_earns_no_pass();
}

fn check_a_population_below_the_minimum_earns_no_pass() {
    let scratch = Scratch::new();
    scratch.write(COMMITTED, r#"{"rows":[]}"#);
    let controls = [
        Fixture {
            exclusion: Some(Exclusion::ReferenceFails),
            ..Fixture::full("excluded/")
        },
        Fixture {
            generated: 19,
            ..Fixture::full("generated-short/")
        },
        Fixture {
            real_crate: false,
            ..Fixture::full("no-crate/")
        },
    ];
    for control in controls {
        write_fixture(&scratch, &control);
        let directory = control.directory;
        let failure = run(&scratch, directory, Mode::Promote, "pin").unwrap_err();
        assert_eq!(failure.code, 1);
        assert_eq!(failure.message, "population below minimum: generate.core");
        assert!(!exists(&scratch, &format!("{directory}grants.json")));
        assert!(run(&scratch, directory, Mode::NoPromote, "pin").is_ok());
    }
    write_fixture(&scratch, &Fixture::full("full/"));
    run(&scratch, "full/", Mode::Promote, "pin").unwrap();
    assert!(exists(&scratch, "full/grants.json"));
    assert_eq!(scratch.read(COMMITTED), br#"{"rows":[]}"#);
}

#[test]
fn no_promotion_writes_no_table() {
    check_no_promotion_writes_no_table();
}

fn check_no_promotion_writes_no_table() {
    let scratch = Scratch::new();
    write_fixture(&scratch, &Fixture::full(""));
    run(&scratch, "", Mode::NoPromote, "pin").unwrap();
    assert!(!exists(&scratch, "grants.json"));
}

#[test]
fn a_differing_candidate_is_a_finding_without_a_pass() {
    check_a_differing_candidate_is_a_finding_without_a_pass();
}

fn check_a_differing_candidate_is_a_finding_without_a_pass() {
    let scratch = Scratch::new();
    let differing = Fixture {
        candidate: outcome("ReferenceCode", 1, "x"),
        ..Fixture::full("")
    };
    write_fixture(&scratch, &differing);
    for mode in [Mode::NoPromote, Mode::Promote] {
        let failure = run(&scratch, "", mode, "pin").unwrap_err();
        assert_eq!(failure.code, 1);
        assert!(failure.message.contains("generated/19.rs"));
    }
    assert!(!exists(&scratch, "grants.json"));
}

#[test]
fn verification_requires_the_committed_row_and_changes_no_file() {
    check_verification_requires_the_committed_row_and_changes_no_file();
}

fn check_verification_requires_the_committed_row_and_changes_no_file() {
    let scratch = Scratch::new();
    write_fixture(&scratch, &Fixture::full(""));
    scratch.write("crates/gate/corpus/epochs.json", "{}");
    scratch.write(COMMITTED, r#"{"rows":[]}"#);
    let failure = run(&scratch, "", Mode::VerifyAuthority, "pin").unwrap_err();
    assert_eq!(failure.code, 2);

    run(&scratch, "", Mode::Promote, "pin").unwrap();
    let table = String::from_utf8(scratch.read("grants.json")).unwrap();
    scratch.write(COMMITTED, &table);
    run(&scratch, "", Mode::VerifyAuthority, "pin").unwrap();
    let failure = run(&scratch, "", Mode::VerifyAuthority, "another pin").unwrap_err();
    assert_eq!(failure.code, 1);
    assert_eq!(scratch.read(COMMITTED), table.as_bytes());
}

fn check_a_changed_panic_column_is_a_difference() {
    let stdout = "panic-location\tx.rs\t1\t10\n";
    let pair = Pair {
        id: "generated/0.rs".to_string(),
        reference: Outcome {
            exit_status: 0,
            kind: OutcomeKind::Ok,
            lane: Lane::ReferenceCode,
            panic: Some("x.rs\t1\t10".to_string()),
            stdout: stdout.to_string(),
        },
        candidate: Outcome {
            exit_status: 0,
            kind: OutcomeKind::Ok,
            lane: Lane::ProductCode,
            panic: Some("x.rs\t1\t11".to_string()),
            stdout: stdout.to_string(),
        },
    };
    let lines = crate::compare::differences(std::slice::from_ref(&pair));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(" panic "), "{lines:?}");
}

#[test]
fn a_changed_panic_column_is_a_difference() {
    check_a_changed_panic_column_is_a_difference();
}
