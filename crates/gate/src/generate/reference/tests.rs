//! Tests of the reference-only run over a scratch corpus.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use receipt::digest::Digest;

use super::{journal, populations, root};
use crate::fixture::Scratch;
use crate::generate::execution::Build;
use crate::generate::generated;
use crate::generate::spool::Spool;
use crate::manifest::{Case, Document, Exclusion, Kind, Population};
use crate::pin;
use crate::run::{Lane, OutcomeKind};

/// Four programs of four probes, listed far from sorted.
const SEEDS: [u64; 4] = [7, 0, 5, 1];
const CORPUS: &str = "crates/gate/corpus";
const SPOOL: &str = "target/gate/reference/generated";

fn case(id: &str, names: &[&str], exclusion: Option<Exclusion>) -> Case {
    Case {
        id: id.to_owned(),
        kind: Kind::Generated,
        path: id.to_owned(),
        digest: Digest::of(id.as_bytes()),
        capabilities: names
            .iter()
            .map(|name| name.parse().expect("a capability"))
            .collect(),
        exclusion,
        lock: None,
        lock_digest: None,
        directives_digest: None,
    }
}

fn document(cases: Vec<Case>) -> Document {
    Document {
        cases,
        journals: BTreeMap::new(),
        sources: BTreeMap::new(),
        outcomes: None,
    }
}

#[test]
fn the_command_root_is_three_levels_above_the_manifest() {
    check_the_command_root_is_three_levels_above_the_manifest();
}

fn check_the_command_root_is_three_levels_above_the_manifest() {
    assert_eq!(root(Path::new("/ws/crates/gate/corpus")), Path::new("/ws"));
    assert_eq!(root(Path::new("/corpus")), Path::new("/"));
}

#[test]
fn each_case_keeps_the_outcome_of_its_own_program() {
    check_each_case_keeps_the_outcome_of_its_own_program();
}

fn check_each_case_keeps_the_outcome_of_its_own_program() {
    let scratch = Scratch::new();
    let directory = scratch.path().join(CORPUS);
    let seeds = SEEDS
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    scratch.write(&format!("{CORPUS}/generated/seeds.txt"), &seeds);
    let mut cases = generated::write_programs(&directory).unwrap();
    cases.reverse();
    let root = root(&directory);
    let build = Build {
        compiler: platform::artifact::toolchain_executable(&pin::toolchain().unwrap(), "rustc"),
        lane: Lane::ReferenceCode,
        candidate: None,
        root: root.clone(),
    };
    let spool = Spool::new(&root, Digest::of(b"compiler"));

    let journal = journal(&build, &spool, &document(cases)).unwrap();

    assert_eq!(journal.len(), SEEDS.len());
    for seed in SEEDS {
        let outcome = &journal[&generated::id(seed)];
        let location = format!("panic-location\tcrates/gate/corpus/generated/{seed}.rs\t");
        assert_eq!((outcome.kind, outcome.exit_status), (OutcomeKind::Ok, 0));
        let panic = outcome.panic.as_deref().unwrap();
        assert!(panic.starts_with(&location), "{seed}: {panic}");
        assert!(outcome.stdout.contains(panic), "{seed}");
    }
    for seed in SEEDS {
        let stdout = &journal[&generated::id(seed)].stdout;
        let foreign = SEEDS.iter().filter(|other| **other != seed);
        for other in foreign {
            let location = format!("generated/{other}.rs");
            assert!(!stdout.contains(&location), "{seed} holds {location}");
        }
    }
    assert!(!scratch.path().join(SPOOL).exists());
}

#[test]
fn population_files_skip_the_later_capabilities_and_sort_their_cases() {
    check_population_files_skip_the_later_capabilities_and_sort_their_cases();
}

fn check_population_files_skip_the_later_capabilities_and_sort_their_cases() {
    let scratch = Scratch::new();
    let directory: PathBuf = scratch.path().join(CORPUS);
    let cases = vec![
        case(
            "generated/1.rs",
            &["generate.core", "generate.debug-vars"],
            None,
        ),
        case(
            "generated/0.rs",
            &["generate.core", "generate.inline-asm"],
            Some(Exclusion::ReferenceFails),
        ),
        case(
            "generated/2.rs",
            &["generate.tls", "generate.global-asm", "generate.unknown"],
            None,
        ),
        case(
            "generated/3.rs",
            &["generate.debug-vars-optimized", "syntax.items"],
            None,
        ),
    ];

    populations(&directory, &document(cases)).unwrap();

    let mut listed = std::fs::read_dir(directory.join("population"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    listed.sort_unstable();
    let mut expected = [
        "generate.core.json",
        "generate.tls.json",
        "generate.unknown.json",
    ]
    .map(String::from)
    .to_vec();
    expected.sort_unstable();
    assert_eq!(listed, expected);
    let path = directory.join("population/generate.core.json");
    let core = Population::load(&path).unwrap();
    let members = core
        .cases
        .iter()
        .map(|member| (member.id.as_str(), member.exclusion))
        .collect::<Vec<_>>();
    assert_eq!(
        members,
        [
            ("generated/0.rs", Some(Exclusion::ReferenceFails)),
            ("generated/1.rs", None),
        ]
    );
}
