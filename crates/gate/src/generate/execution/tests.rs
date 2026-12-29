//! Crate and generated case pairs on disposable fixtures. A stand-in compiler
//! role refuses a candidate without `generate.unwind` as a miss, and else
//! compiles with the pinned compiler and removes `.comment`.

mod hardening;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;

use super::{Candidate, Tools, pairs};
use crate::compare::{Corpus, differences, fixture_binding, pass};
use crate::corpus::write_script;
use crate::fixture::Scratch;
use crate::manifest::{Case, Kind};
use crate::pin;
use crate::run::{Lane, OutcomeKind, Pair};

const FILES: [(&str, &str); 4] = [
    (
        "Cargo.toml",
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
    ),
    (
        "src/lib.rs",
        "pub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(1, 2), 3);\n    }\n}\n",
    ),
    (
        "src/main.rs",
        "fn main() {\n    println!(\"{}\", mini::add(2, 2));\n}\n",
    ),
    (
        "tests/it.rs",
        "#[test]\nfn runs_the_binary() {\n    let run = std::process::Command::new(env!(\"CARGO_BIN_EXE_mini\"))\n        .output()\n        .unwrap();\n    assert_eq!(run.stdout, b\"4\\n\");\n}\n",
    ),
];
pub(super) const LOCK: &str = "version = 4\n\n[[package]]\nname = \"mini\"\nversion = \"0.1.0\"\n";
const GENERATED: &str = "fn main() {\n    println!(\"panic-location\\tx.rs\\t1\\t{}\", 1);\n}\n";

const ROLE: &str = r#"#!/bin/sh
set -eu
line=$(cat)
case ${line%%]*} in
*'"generate.unwind"'*) ;;
*)
    printf '{"miss":{"capability":"generate.unwind"}}\n' >&2
    exit 101
    ;;
esac
out=
previous=
for argument in "$@"; do
    case $previous in
    --out-dir) out=$argument ;;
    -o) out=$(dirname "$argument") ;;
    esac
    previous=$argument
done
printf '%s\n' "$out" >>@LOG@
if [ -n "${CARGO_BIN_EXE_mini:-}" ]; then
    printf '%s\n' "$CARGO_BIN_EXE_mini" >>@LOG@.bin
fi
@RUSTC@ "$@" -C save-temps
for object in "$out"/*.o "$out"/*.rlib; do
    if [ -e "$object" ]; then
        objcopy -R .comment "$object"
    fi
done
"#;

pub(super) struct Fixture {
    pub(super) scratch: Scratch,
    pub(super) tools: Tools,
}

pub(super) fn pack_archive(scratch: &Scratch, files: &[(&str, &str)]) {
    let source = scratch.path().join("source/mini-0.1.0");
    let _ = std::fs::remove_dir_all(&source);
    for (name, content) in files {
        scratch.write(&format!("source/mini-0.1.0/{name}"), content);
    }
    let crates = scratch.path().join("corpus/crates");
    std::fs::create_dir_all(&crates).unwrap();
    std::fs::create_dir_all(scratch.path().join("corpus/vendor")).unwrap();
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(crates.join("mini-0.1.0.crate"))
        .arg("-C")
        .arg(scratch.path().join("source"))
        .arg("mini-0.1.0")
        .status()
        .unwrap();
    assert!(packed.success());
    scratch.write("corpus/locks/mini-0.1.0.lock", LOCK);
}

pub(super) fn fixture() -> Fixture {
    let scratch = Scratch::new();
    pack_archive(&scratch, &FILES);
    let pin = pin::toolchain().unwrap();
    let role = scratch.path().join("role.sh");
    let log = scratch.path().join("log");
    let script = ROLE
        .replace("@LOG@", &log.display().to_string())
        .replace("@RUSTC@", &pin.join("bin/rustc").display().to_string());
    write_script(&role, &script).unwrap();
    let tools = Tools {
        pin,
        role,
        root: scratch.path().to_path_buf(),
    };
    Fixture { scratch, tools }
}

impl Fixture {
    pub(super) fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.scratch.path().join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub(super) fn crate_case(&self, id: &str) -> Case {
        let read = |name: &str| Digest::of(&std::fs::read(self.scratch.path().join(name)).unwrap());
        Case {
            id: id.to_owned(),
            kind: Kind::Crate,
            path: "crates/mini-0.1.0.crate".to_owned(),
            digest: read("corpus/crates/mini-0.1.0.crate"),
            capabilities: Vec::new(),
            exclusion: None,
            lock: Some("locks/mini-0.1.0.lock".to_owned()),
            lock_digest: Some(read("corpus/locks/mini-0.1.0.lock")),
            directives_digest: None,
        }
    }

    pub(super) fn generated_case(&self, seed: u64) -> Case {
        let name = format!("crates/gate/corpus/generated/{seed}.rs");
        Case {
            id: format!("generated/{seed}.rs"),
            kind: Kind::Generated,
            path: format!("generated/{seed}.rs"),
            digest: self.scratch.write(&name, GENERATED),
            capabilities: Vec::new(),
            exclusion: None,
            lock: None,
            lock_digest: None,
            directives_digest: None,
        }
    }

    pub(super) fn observe_alone(&self, cases: &[&Case], permitted: &[&str]) -> Vec<Pair> {
        self.observe_in(cases, permitted, None)
    }

    pub(super) fn observe_shared(&self, cases: &[&Case], permitted: &[&str]) -> Vec<Pair> {
        let results = self.scratch.path().join("results");
        self.observe_in(cases, permitted, Some(&results))
    }

    fn observe_in(&self, cases: &[&Case], permitted: &[&str], results: Option<&Path>) -> Vec<Pair> {
        let permitted: Vec<Capability> = permitted.iter().map(|name| capability(name)).collect();
        let tested = capability("generate.unwind");
        let corpus = self.scratch.path().join("corpus");
        let candidate = Candidate {
            tested: &tested,
            permitted: &permitted,
            corpus: &corpus,
        };
        pairs(&self.tools, cases, &candidate, results).unwrap()
    }
}

fn capability(name: &str) -> Capability {
    name.parse().unwrap()
}

fn bytes(pairs: &[Pair]) -> Vec<u8> {
    canonical::to_vec(&pairs).unwrap()
}

#[test]
fn a_crate_case_replays_each_unit_into_its_own_directory() {
    check_a_crate_case_replays_each_unit_into_its_own_directory();
}

fn check_a_crate_case_replays_each_unit_into_its_own_directory() {
    let fixture = fixture();
    let cases = [
        fixture.crate_case("crates/b.crate"),
        fixture.crate_case("crates/a.crate"),
    ];
    let selected: Vec<&Case> = cases.iter().collect();
    let seen = fixture.observe_alone(&selected, &["generate.core", "generate.unwind"]);
    let ids: Vec<&str> = seen.iter().map(|pair| pair.id.as_str()).collect();
    assert_eq!(ids, ["crates/a.crate", "crates/b.crate"]);
    assert_eq!(differences(&seen), Vec::<String>::new());
    let observed = &seen[0].candidate.stdout;
    assert!(observed.contains(r#""name":"tests::adds","outcome":"passed""#));
    assert!(observed.contains(r#""name":"runs_the_binary","outcome":"passed""#));
    assert_eq!(seen[0].candidate.lane, Lane::ProductCode);
    let directories = fixture.lines("log");
    let distinct: BTreeSet<&String> = directories.iter().collect();
    assert_eq!(distinct.len(), directories.len(), "{directories:?}");
    assert!(directories.len() >= 8, "{directories:?}");
    let binaries = fixture.lines("log.bin");
    assert_ne!(binaries, Vec::<String>::new());
    assert!(binaries.iter().all(|path| path.contains("/replay/")));
}

#[test]
fn a_withheld_capability_is_a_fallback_that_is_never_shared() {
    check_a_withheld_capability_is_a_fallback_that_is_never_shared();
}

fn check_a_withheld_capability_is_a_fallback_that_is_never_shared() {
    let fixture = fixture();
    let case = fixture.crate_case("crates/a.crate");
    let seen = fixture.observe_shared(&[&case], &["generate.core"]);
    assert_eq!(seen[0].candidate.kind, OutcomeKind::Fallback);
    assert_eq!(seen[0].candidate.stdout, "mini: miss generate.unwind");
    assert_ne!(differences(&seen), Vec::<String>::new());
    let results = fixture.scratch.path().join("results");
    assert_eq!(std::fs::read_dir(results).unwrap().count(), 0);
}

#[test]
fn a_mixed_population_closes_the_gate_and_reuses_shared_executions() {
    check_a_mixed_population_closes_the_gate_and_reuses_shared_executions();
}

fn check_a_mixed_population_closes_the_gate_and_reuses_shared_executions() {
    let fixture = fixture();
    let mut cases = vec![fixture.crate_case("crates/a.crate")];
    cases.extend((0..20).map(|seed| fixture.generated_case(seed)));
    let selected: Vec<&Case> = cases.iter().collect();
    let permitted = ["generate.core", "generate.unwind"];
    let first = fixture.observe_shared(&selected, &permitted);
    let compiled = fixture.lines("log").len();
    let second = fixture.observe_shared(&selected, &permitted);
    assert_eq!(fixture.lines("log").len(), compiled);
    assert_eq!(bytes(&first), bytes(&second));
    let corpus = Corpus {
        manifest: Digest::of(b"manifest"),
        population: Digest::of(b"population"),
        qualifying: cases
            .iter()
            .map(|case| (case.id.clone(), case.kind))
            .collect(),
    };
    let binding = fixture_binding(pin::current().unwrap(), &corpus);
    pass(&capability("generate.unwind"), binding, &corpus, &first).unwrap();
    let widened = ["generate.core", "generate.tls", "generate.unwind"];
    let third = fixture.observe_shared(&selected[..1], &widened);
    assert!(fixture.lines("log").len() > compiled);
    assert_eq!(third[0].candidate.stdout, first[0].candidate.stdout);
}

#[test]
fn pairs_rejects_an_unsorted_permitted_set() {
    check_pairs_rejects_an_unsorted_permitted_set();
}

fn check_pairs_rejects_an_unsorted_permitted_set() {
    let fixture = fixture();
    let case = fixture.crate_case("crates/a.crate");
    let permitted = vec![capability("generate.unwind"), capability("generate.core")];
    let tested = capability("generate.unwind");
    let corpus = fixture.scratch.path().join("corpus");
    let candidate = Candidate {
        tested: &tested,
        permitted: &permitted,
        corpus: &corpus,
    };
    let result = pairs(&fixture.tools, &[&case], &candidate, None);
    assert!(result.is_err());
}

#[test]
fn candidate_line_is_canonical_and_scrub_list_is_complete() {
    check_candidate_line_is_canonical_and_scrub_list_is_complete();
}

fn check_candidate_line_is_canonical_and_scrub_list_is_complete() {
    let tested = capability("generate.unwind");
    let permitted = vec![capability("generate.core"), capability("generate.unwind")];
    let corpus = Path::new("corpus").to_path_buf();
    let candidate = Candidate {
        tested: &tested,
        permitted: &permitted,
        corpus: &corpus,
    };
    let mut expected = br#"{"capabilities":["generate.core","generate.unwind"],"capability":"generate.unwind","front":"ReferenceFront","lane":"ProductCode"}"#
        .to_vec();
    expected.push(b'\n');
    assert_eq!(candidate.line().unwrap(), expected);
    let control: Vec<String> = super::CONTROL
        .iter()
        .chain(&super::EXECUTION)
        .map(std::string::ToString::to_string)
        .collect();
    for name in ["CRABINARY_ADAPTER_COPY", "CRABINARY_ROLE"] {
        assert!(control.contains(&name.to_owned()), "{name}");
    }
    assert_eq!(control.iter().collect::<BTreeSet<_>>().len(), control.len());
}

#[test]
fn malformed_result_file_is_rejected() {
    check_malformed_result_file_is_rejected();
}

fn check_malformed_result_file_is_rejected() {
    let fixture = fixture();
    let case = fixture.crate_case("crates/a.crate");
    let permitted = vec![capability("generate.core"), capability("generate.unwind")];
    let tested = capability("generate.unwind");
    let corpus = fixture.scratch.path().join("corpus");
    let candidate = Candidate {
        tested: &tested,
        permitted: &permitted,
        corpus: &corpus,
    };
    let results = fixture.scratch.path().join("results");
    let first = pairs(&fixture.tools, &[&case], &candidate, Some(&results)).unwrap();
    assert_eq!(first.len(), 1);
    let mut files: Vec<_> = std::fs::read_dir(&results)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let file = files.pop().unwrap();
    let mut contents = std::fs::read(&file).unwrap();
    assert_ne!(contents, [] as [u8; 0]);
    contents[0] ^= 0xff;
    std::fs::write(&file, &contents).unwrap();
    assert!(pairs(&fixture.tools, &[&case], &candidate, Some(&results)).is_err());
}

#[test]
fn empty_permitted_set_is_a_withheld_control() {
    check_empty_permitted_set_is_a_withheld_control();
}

fn check_empty_permitted_set_is_a_withheld_control() {
    let fixture = fixture();
    let case = fixture.crate_case("crates/a.crate");
    let seen = fixture.observe_shared(&[&case], &[]);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].candidate.kind, OutcomeKind::Fallback);
    let results = fixture.scratch.path().join("results");
    assert_eq!(std::fs::read_dir(results).unwrap().count(), 0);
}

#[test]
fn unequal_result_file_is_rejected() {
    check_unequal_result_file_is_rejected();
}

fn check_unequal_result_file_is_rejected() {
    let fixture = fixture();
    let cases = [
        fixture.crate_case("crates/a.crate"),
        fixture.crate_case("crates/b.crate"),
    ];
    let selected: Vec<&Case> = cases.iter().collect();
    let permitted = vec![capability("generate.core"), capability("generate.unwind")];
    let tested = capability("generate.unwind");
    let corpus = fixture.scratch.path().join("corpus");
    let candidate = Candidate {
        tested: &tested,
        permitted: &permitted,
        corpus: &corpus,
    };
    let results = fixture.scratch.path().join("results");
    pairs(&fixture.tools, &selected, &candidate, Some(&results)).unwrap();
    let files: Vec<_> = std::fs::read_dir(&results)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 2);
    let first_contents = std::fs::read(&files[0]).unwrap();
    let second_contents = std::fs::read(&files[1]).unwrap();
    std::fs::write(&files[0], &second_contents).unwrap();
    std::fs::write(&files[1], &first_contents).unwrap();
    assert!(pairs(&fixture.tools, &selected, &candidate, Some(&results)).is_err());
}
