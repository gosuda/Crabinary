use std::{io::Write as _, path::Path};

use super::names::planted;
use super::tables::Row;
use super::{Report, command, edges, licences, scan};
use crate::fixture::Scratch;

const CONSTRAINTS: &str = "\
| rule | limit or scan |
|---|---|
| Licences | The list: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`. A `GPL` id fails. |

## Authorized dependencies

| crate | version | licence | checksum | requirement |
|---|---|---|---|---|
| `serde` | 1.0.0 | MIT | `0123456789012345678901234567890123456789012345678901234567890123` | D53 |
";

const LOCK: &str = "\
version = 4
[[package]]
name = \"crabinary\"
version = \"0.1.0\"
[[package]]
name = \"gate\"
version = \"0.1.0\"
[[package]]
name = \"receipt\"
version = \"0.1.0\"
dependencies = [\"serde\"]
[[package]]
name = \"serde\"
version = \"1.0.0\"
source = \"registry+https://github.com/rust-lang/crates.io-index\"
checksum = \"0123456789012345678901234567890123456789012345678901234567890123\"
";

const CONFIG: &str = "\
[source.crates-io]
replace-with = \"vendored\"
[source.vendored]
directory = \"vendor\"
";

pub(super) fn manifest(name: &str) -> String {
    let dependency = if name == "receipt" {
        "serde = \"1\"\n"
    } else {
        ""
    };
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n{dependency}"
    )
}

/// The crates of stage S0.
pub(super) const BASE: [&str; 3] = ["crabinary", "receipt", "gate"];

/// Every later crate up to stage S5, in the order of the record.
const LATER: [(u8, &str); 12] = [
    (1, "platform"),
    (1, "reference_1_101"),
    (1, "instance"),
    (1, "generate"),
    (1, "store"),
    (2, "derive"),
    (2, "effect"),
    (2, "package"),
    (2, "runner"),
    (3, "editor"),
    (5, "syntax"),
    (6, "resolve"),
];

pub(super) fn workspace(names: &[&str]) -> String {
    let quoted = names.iter().map(|name| format!("\"crates/{name}\""));
    let dirs: Vec<String> = quoted.collect();
    format!(
        "[workspace]\nresolver = \"2\"\nmembers = [{}]\n",
        dirs.join(", ")
    )
}

/// Moves a clean tree to `stage` with a stub member for each crate it adds.
pub(super) fn advance(tree: &Scratch, stage: u8) {
    let mut names = BASE.to_vec();
    let mut lock = LOCK.to_owned();
    for (_, name) in LATER.iter().filter(|(first, _)| *first <= stage) {
        tree.write(&format!("crates/{name}/Cargo.toml"), &manifest(name));
        if *name == "reference_1_101" {
            tree.write(
                "crates/reference_1_101/src/lib.rs",
                &format!("extern crate {}{};\n", "rustc", "_driver"),
            );
        } else {
            tree.write(&format!("crates/{name}/src/lib.rs"), "");
        }
        lock.push_str("[[package]]\nname = \"");
        lock.push_str(name);
        lock.push_str("\"\nversion = \"0.1.0\"\n");
        names.push(name);
    }
    tree.write("Cargo.lock", &lock);
    tree.write("Cargo.toml", &workspace(&names));
    tree.write("crates/gate/stage", &format!("S{stage}"));
}

fn vendored(licence: &str) -> String {
    format!("[package]\nname = \"serde\"\nversion = \"1.0.0\"\nlicense = \"{licence}\"\n")
}

pub(super) fn clean() -> Scratch {
    let tree = Scratch::new();
    tree.write("Cargo.toml", &workspace(&BASE));
    tree.write("crates/gate/stage", "S0");
    tree.write("CONSTRAINTS.md", CONSTRAINTS);
    tree.write("Cargo.lock", LOCK);
    tree.write(".cargo/config.toml", CONFIG);
    tree.write("vendor/serde/Cargo.toml", &vendored("MIT"));
    tree.write("vendor/serde/src/lib.rs", "");
    tree.write(
        "vendor/serde/.cargo-checksum.json",
        r#"{"files":{},"package":"0123456789012345678901234567890123456789012345678901234567890123"}"#,
    );
    for name in BASE {
        tree.write(&format!("crates/{name}/Cargo.toml"), &manifest(name));
        tree.write(&format!("crates/{name}/src/lib.rs"), "");
    }
    let uses = "      - uses: a/b@0123456789012345678901234567890123456789 # v1\n";
    tree.write(".github/workflows/check.yml", uses);
    tree.write("scripts/check", "");
    tree.write("scripts/build_adapter", planted::EXEMPT_TEXT);
    tree
}

pub(super) fn append(tree: &Scratch, path: &str, text: &str) {
    let mut options = std::fs::OpenOptions::new();
    let file = options
        .create(true)
        .append(true)
        .open(tree.path().join(path));
    let written = file.and_then(|mut file| file.write_all(text.as_bytes()));
    assert!(written.is_ok(), "{path}: {written:?}");
}

pub(super) fn rules(tree: &Scratch) -> Vec<&'static str> {
    match scan(tree.path()) {
        Ok(Report { findings, .. }) => findings.iter().map(|finding| finding.rule).collect(),
        Err(_) => vec!["tool error"],
    }
}

pub(super) fn code(tree: &Scratch) -> u8 {
    let root = tree.path().display().to_string();
    command(&[root]).map_or_else(|failure| failure.code, |()| 0)
}

#[test]
fn clean_tree_passes() {
    assert_clean_tree_passes();
}

fn assert_clean_tree_passes() {
    let tree = clean();
    assert_eq!(rules(&tree), Vec::<&str>::new());
    assert_eq!(code(&tree), 0);
}

#[test]
fn driver_library_name_is_a_platform_host_artifact_only() {
    assert_driver_library_name_is_a_platform_host_artifact_only();
}

fn assert_driver_library_name_is_a_platform_host_artifact_only() {
    let tree = clean();
    advance(&tree, 1);
    let name = ["rustc", "driver"].join("_");
    let source = format!("pub const NAME: &str = \"{name}\";\n");
    tree.write("crates/platform/src/lib.rs", &source);
    let compiler_rule = format!("{}{}", "rustc", "_* confinement");
    assert!(!rules(&tree).contains(&compiler_rule.as_str()));
    tree.write("crates/receipt/src/lib.rs", &source);
    assert!(rules(&tree).contains(&compiler_rule.as_str()));
}

#[test]
fn empty_directory_is_a_tool_error() {
    assert_empty_directory_is_a_tool_error();
}

fn assert_empty_directory_is_a_tool_error() {
    assert_eq!(code(&Scratch::new()), 2);
}

#[test]
fn each_seeded_violation_names_its_rule() {
    assert_each_seeded_violation_names_its_rule();
}

fn assert_each_seeded_violation_names_its_rule() {
    for (path, text, rule) in planted::APPENDED {
        let tree = clean();
        append(&tree, path, text);
        assert!(rules(&tree).contains(rule), "{path}: {text}");
        assert_eq!(code(&tree), 1, "{path}: {text}");
    }
}

#[test]
fn exempt_files_hold_planted_text_in_literals() {
    assert_exempt_files_hold_planted_text_in_literals();
}

fn assert_exempt_files_hold_planted_text_in_literals() {
    let tree = clean();
    tree.write("crates/gate/src/fault.rs", planted::EXEMPT_TEXT);
    tree.write("crates/gate/corpus/x/Cargo.toml", "not toml [");
    assert_eq!(rules(&tree), Vec::<&str>::new());
}

#[test]
fn unlisted_member_and_missing_replacement_fail() {
    assert_unlisted_member_and_missing_replacement_fail();
}

fn assert_unlisted_member_and_missing_replacement_fail() {
    let tree = clean();
    tree.write(
        "Cargo.toml",
        &workspace(&["crabinary", "receipt", "gate", "odd"]),
    );
    tree.write("crates/odd/Cargo.toml", &manifest("odd"));
    append(
        &tree,
        "Cargo.lock",
        "[[package]]\nname = \"odd\"\nversion = \"0.1.0\"\n",
    );
    tree.write(".cargo/config.toml", "");
    assert_eq!(
        rules(&tree),
        ["members", "source replacement", "authorized packages"]
    );
}

#[test]
fn a_vendored_licence_outside_the_list_fails() {
    assert_a_vendored_licence_outside_the_list_fails();
}

fn assert_a_vendored_licence_outside_the_list_fails() {
    let tree = clean();
    tree.write("vendor/serde/Cargo.toml", &vendored("GPL-3.0"));
    assert_eq!(rules(&tree), ["licences"]);
}

#[test]
fn licence_expressions_follow_their_operators() {
    assert_licence_expressions_follow_their_operators();
}

fn assert_licence_expressions_follow_their_operators() {
    let allowed = ["MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception"].map(String::from);
    for (expression, expected) in [
        ("MIT/GPL-3.0", true),
        ("GPL-3.0 OR Apache-2.0 WITH LLVM-exception", true),
        ("(MIT OR GPL-3.0) AND Apache-2.0", true),
        ("MIT AND GPL-3.0", false),
        ("MIT WITH LLVM-exception", false),
        ("MIT OR", false),
        ("", false),
    ] {
        assert_eq!(
            licences::permitted(expression, &allowed),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn unreadable_inputs_are_tool_errors() {
    assert_unreadable_inputs_are_tool_errors();
}

fn assert_unreadable_inputs_are_tool_errors() {
    for (path, text) in [
        ("Cargo.lock", "["),
        ("vendor/serde/Cargo.toml", "["),
        ("CONSTRAINTS.md", "no tables\n"),
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/absent\"]\n"),
        ("crates/gate/corpus/stage_versions.json", "["),
    ] {
        let tree = clean();
        tree.write(path, text);
        assert_eq!(code(&tree), 2, "{path}");
    }
}

#[test]
fn a_stage_version_must_be_literal_and_recorded() {
    assert_a_stage_version_must_be_literal_and_recorded();
}

fn assert_a_stage_version_must_be_literal_and_recorded() {
    let tree = clean();
    advance(&tree, 2);
    let versions = "crates/gate/corpus/stage_versions.json";
    tree.write(versions, "{\"execute\":\"0.1.0\"}");
    assert_eq!(rules(&tree), Vec::<&str>::new());
    tree.write(versions, "{\"execute\":\"0.2.0\"}");
    assert_eq!(rules(&tree), ["stage versions"]);
    let inherited = "[package]\nname = \"runner\"\nversion.workspace = true\n";
    tree.write("crates/runner/Cargo.toml", inherited);
    tree.write(versions, "{}");
    assert_eq!(rules(&tree), ["authorized packages", "stage versions"]);
}

fn rows(outside: &'static [&'static str]) -> [Row; 3] {
    [
        Row {
            name: "crabinary",
            first: 0,
            crates: &[],
            outside: &[],
            dev: &[],
        },
        Row {
            name: "receipt",
            first: 0,
            crates: &[],
            outside: &["serde"],
            dev: &[],
        },
        Row {
            name: "gate",
            first: 0,
            crates: &[],
            outside,
            dev: &[],
        },
    ]
}

#[test]
fn the_edge_rule_follows_the_given_table() {
    assert_the_edge_rule_follows_the_given_table();
}

fn assert_the_edge_rule_follows_the_given_table() {
    let tree = clean();
    append(&tree, "crates/gate/Cargo.toml", "serde = \"1\"\n");
    let mut findings = Vec::new();
    let Ok(loaded) = super::tree::Tree::load(tree.path()) else {
        panic!("the clean tree loads")
    };
    edges::check(&loaded, &rows(&["serde"]), &mut findings);
    assert!(findings.is_empty(), "{findings:?}");
    edges::check(&loaded, &rows(&[]), &mut findings);
    assert_eq!(findings.len(), 1);
}

#[test]
fn compiler_namers_must_be_exactly_one() {
    assert_compiler_namers_must_be_exactly_one();
}

fn assert_count_finding(tree: &Scratch, count: usize) {
    let report = match scan(tree.path()) {
        Ok(report) => report,
        Err(failure) => panic!("scan of {} failed: {failure:?}", tree.path().display()),
    };
    let found: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.detail.starts_with("workspace members"))
        .collect();
    assert_eq!(found.len(), 1, "{:?}", report.findings);
    let finding = found[0];
    assert_eq!(finding.rule, format!("{}{}", "rustc", "_* confinement"));
    assert_eq!(finding.path.as_path(), Path::new("Cargo.toml"));
    let want = format!(": {count} (expected 1)");
    assert!(finding.detail.contains(&want), "{}", finding.detail);
    assert_eq!(code(tree), 1);
}

fn assert_compiler_namers_must_be_exactly_one() {
    let tree = clean();
    assert_eq!(code(&tree), 0);
    advance(&tree, 1);
    tree.write("crates/reference_1_101/src/lib.rs", "");
    assert_count_finding(&tree, 0);
    let source = format!("extern crate {}{};\n", "rustc", "_driver");
    tree.write("crates/reference_1_101/src/lib.rs", &source);
    tree.write("crates/reference_1_101/src/extra.rs", &source);
    assert_eq!(code(&tree), 0);
    tree.write("crates/receipt/src/lib.rs", &source);
    assert_count_finding(&tree, 2);
}
