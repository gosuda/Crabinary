//! Deterministic 100-edit sequence generator and synthetic Section 9.4 project archetypes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::CrabinaryError;

use super::stats::SplitMix64;

/// Total edits in a single Section 9.4 sequence.
pub const EDIT_SEQUENCE_LEN: usize = 100;

/// Classification of edits matching the exact Section 9.4 distribution table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditKind {
    /// Edit inside a private function body (45 of 100).
    PrivateBody,
    /// Whitespace or blank-line insertion affecting source positions (15 of 100).
    WhitespacePosition,
    /// Edit inside an `#[inline]` or generic function body (10 of 100).
    GenericInline,
    /// Edit updating the exported `pub const API_REVISION` item (10 of 100).
    PublicApi,
    /// Edit restricted to test code (10 of 100).
    TestOnly,
    /// Edit to an input file consumed by `build.rs` (5 of 100).
    GeneratorInput,
    /// Toggle of a Cargo feature selection (5 of 100).
    FeatureSelection,
}

impl EditKind {
    /// Exact `(kind, count)` distribution mandated by `SPEC.md` Section 9.4.
    pub const DISTRIBUTION: [(Self, usize); 7] = [
        (Self::PrivateBody, 45),
        (Self::WhitespacePosition, 15),
        (Self::GenericInline, 10),
        (Self::PublicApi, 10),
        (Self::TestOnly, 10),
        (Self::GeneratorInput, 5),
        (Self::FeatureSelection, 5),
    ];
}

/// Ordered command executed after an edit (`SPEC.md` 9.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditRequestKind {
    /// Persist the edited file to disk.
    Save,
    /// Run compiler checking without linking.
    Check,
    /// Run a development build.
    Build,
    /// Run the selected test suite.
    Test,
}

const SAVE_TEST: &[EditRequestKind] = &[EditRequestKind::Save, EditRequestKind::Test];
const SAVE_BUILD: &[EditRequestKind] = &[EditRequestKind::Save, EditRequestKind::Build];
const SAVE_CHECK: &[EditRequestKind] = &[EditRequestKind::Save, EditRequestKind::Check];
const SAVE_BUILD_TEST: &[EditRequestKind] = &[
    EditRequestKind::Save,
    EditRequestKind::Build,
    EditRequestKind::Test,
];

/// One deterministic step in a 100-edit Section 9.4 sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledEdit {
    /// Zero-based position in `0..100`.
    pub index: usize,
    /// Category of edit.
    pub kind: EditKind,
    /// Relative path inside the materialized project modified by this edit.
    pub target_file: &'static str,
    /// Monotonic per-kind edit counter starting at 1.
    pub revision: u32,
    /// Optional Cargo feature flag enabled for [`EditKind::FeatureSelection`] edits.
    pub feature_flag: Option<&'static str>,
    /// Ordered save, check, build, and test operations required after applying this edit.
    pub requests: &'static [EditRequestKind],
}

impl ScheduledEdit {
    /// Returns the first-test (B1) and development-build (B2) trials for a private edit.
    ///
    /// Restore the same pre-edit state before each trial. Running one trial on the
    /// other's outputs warms its cache. Keep the original mixed sequence for total costs.
    #[must_use]
    pub const fn private_latency_trials(self) -> Option<[Self; 2]> {
        if !matches!(self.kind, EditKind::PrivateBody) {
            return None;
        }
        Some([
            Self {
                requests: SAVE_TEST,
                ..self
            },
            Self {
                requests: SAVE_BUILD,
                ..self
            },
        ])
    }
}

/// Five synthetic project archetypes matching `SPEC.md` Section 9.4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProjectArchetype {
    /// Small workspace containing one crate.
    SingleCrate,
    /// Multi-crate order book library, simulator crate, and two integration tests.
    MultiCrateOrderBook,
    /// Crate with generic structs and `#[inline]` helpers.
    GenericHeavy,
    /// Crate with nested declarative macros and a `build.rs` generator input.
    MacroAndGenerated,
    /// Workspace containing multiple independent integration test files.
    ManyIntegrationTests,
}

impl ProjectArchetype {
    /// All five Section 9.4 project archetypes.
    pub const ALL: [Self; 5] = [
        Self::SingleCrate,
        Self::MultiCrateOrderBook,
        Self::GenericHeavy,
        Self::MacroAndGenerated,
        Self::ManyIntegrationTests,
    ];

    /// Stable directory-friendly identifier.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SingleCrate => "single-crate",
            Self::MultiCrateOrderBook => "multi-crate-order-book",
            Self::GenericHeavy => "generic-heavy",
            Self::MacroAndGenerated => "macro-and-generated",
            Self::ManyIntegrationTests => "many-integration-tests",
        }
    }

    const fn target_for(self, kind: EditKind) -> &'static str {
        match (self, kind) {
            (Self::MultiCrateOrderBook, EditKind::PrivateBody | EditKind::WhitespacePosition) => {
                "book/src/private_math.rs"
            }
            (Self::MultiCrateOrderBook, EditKind::GenericInline) => "book/src/inline_ops.rs",
            (Self::MultiCrateOrderBook, EditKind::PublicApi) => "book/src/lib.rs",
            (Self::MultiCrateOrderBook, EditKind::TestOnly) => "sim/tests/int_a.rs",
            (Self::MultiCrateOrderBook, EditKind::GeneratorInput) => "book/gen/input.txt",
            (Self::MultiCrateOrderBook, EditKind::FeatureSelection) => "book/Cargo.toml",
            (_, EditKind::PrivateBody | EditKind::WhitespacePosition) => "src/private_math.rs",
            (_, EditKind::GenericInline) => "src/inline_ops.rs",
            (_, EditKind::PublicApi) => "src/lib.rs",
            (_, EditKind::TestOnly) => "tests/int_0.rs",
            (_, EditKind::GeneratorInput) => "gen/input.txt",
            (_, EditKind::FeatureSelection) => "Cargo.toml",
        }
    }

    /// Writes a compact, offline-compilable Rust 2024 project matching this archetype into `root`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] if directories or files cannot be written.
    pub fn materialize(self, root: &Path) -> Result<(), CrabinaryError> {
        match self {
            Self::SingleCrate => materialize_single(root, "synth_single", false, false, 1),
            Self::MultiCrateOrderBook => materialize_order_book(root),
            Self::GenericHeavy => materialize_single(root, "synth_generic", true, false, 2),
            Self::MacroAndGenerated => materialize_single(root, "synth_macro", false, true, 1),
            Self::ManyIntegrationTests => materialize_single(root, "synth_tests", false, false, 6),
        }
    }

    /// Applies `edit` to a materialized project rooted at `root`, returning the primary written path.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] if any target file cannot be read or written.
    pub fn apply_edit(self, root: &Path, edit: &ScheduledEdit) -> Result<PathBuf, CrabinaryError> {
        let target = root.join(edit.target_file);
        match edit.kind {
            EditKind::PrivateBody => {
                let current = fs::read_to_string(&target)
                    .map_err(|err| CrabinaryError::io_path("read private_math.rs", &target, err))?;
                let leading_newlines = current.bytes().take_while(|&b| b == b'\n').count();
                let prefix = "\n".repeat(leading_newlines);
                let delta = edit.revision;
                let source = format!(
                    "{prefix}pub(crate) fn hidden_bias() -> i64 {{\n    let step = {delta}_i64;\n    step - step + 3\n}}\n"
                );
                write_file(&target, &source)?;
            }
            EditKind::WhitespacePosition => {
                let current = fs::read_to_string(&target)
                    .map_err(|err| CrabinaryError::io_path("read private_math.rs", &target, err))?;
                let body = current.trim_start_matches('\n');
                let blanks = "\n".repeat(usize::try_from(edit.revision % 5 + 1).unwrap_or(1));
                let source = format!("{blanks}{body}");
                write_file(&target, &source)?;
            }
            EditKind::GenericInline => {
                let rev = i64::from(edit.revision);
                let source = format!(
                    "#[inline]\npub fn scale_value<const FACTOR: i64>(x: i64) -> i64 {{\n    (x + {rev} - {rev}) * FACTOR\n}}\n"
                );
                write_file(&target, &source)?;
            }
            EditKind::PublicApi => {
                let rev = edit.revision;
                let current = fs::read_to_string(&target)
                    .map_err(|err| CrabinaryError::io_path("read lib.rs", &target, err))?;
                let updated = replace_marker_line(
                    &current,
                    "pub const API_REVISION: u32 = ",
                    &format!("pub const API_REVISION: u32 = {rev};"),
                );
                write_file(&target, &updated)?;
            }
            EditKind::TestOnly => {
                let rev = edit.revision;
                let krate = match self {
                    Self::SingleCrate => "synth_single",
                    Self::MultiCrateOrderBook => "sim",
                    Self::GenericHeavy => "synth_generic",
                    Self::MacroAndGenerated => "synth_macro",
                    Self::ManyIntegrationTests => "synth_tests",
                };
                let source = format!(
                    "#[test]\nfn check_round_{rev}() {{\n    assert!({krate}::compute(4) >= 11);\n}}\n"
                );
                write_file(&target, &source)?;
            }
            EditKind::GeneratorInput => {
                write_file(&target, &format!("{}\n", edit.revision))?;
            }
            EditKind::FeatureSelection => {
                let current = fs::read_to_string(&target)
                    .map_err(|err| CrabinaryError::io_path("read Cargo.toml", &target, err))?;
                let replacement = match edit.feature_flag {
                    Some(flag) => format!("default = [\"{flag}\"]"),
                    None => "default = []".to_owned(),
                };
                let updated = replace_marker_line(&current, "default = ", &replacement);
                write_file(&target, &updated)?;
            }
        }
        Ok(target)
    }
}

/// Generates a deterministic 100-edit sequence with the exact Section 9.4 kind counts.
#[must_use]
pub fn generate_edit_sequence(archetype: ProjectArchetype, seed: u64) -> Vec<ScheduledEdit> {
    let mut kinds = Vec::with_capacity(EDIT_SEQUENCE_LEN);
    for (kind, count) in EditKind::DISTRIBUTION {
        for _ in 0..count {
            kinds.push(kind);
        }
    }
    let mut rng = SplitMix64::new(seed ^ u64::from(archetype_salt(archetype)));
    for i in (1..kinds.len()).rev() {
        let j = rng.next_usize(i + 1);
        kinds.swap(i, j);
    }

    let mut counters = [0_u32; 7];
    let mut sequence = Vec::with_capacity(EDIT_SEQUENCE_LEN);
    for (index, kind) in kinds.into_iter().enumerate() {
        let slot = kind_slot(kind);
        counters[slot] += 1;
        let revision = counters[slot];
        let feature_flag = if kind == EditKind::FeatureSelection && revision % 2 == 1 {
            Some("extra-check")
        } else {
            None
        };
        let requests = match kind {
            EditKind::WhitespacePosition => SAVE_CHECK,
            EditKind::PublicApi | EditKind::FeatureSelection | EditKind::GeneratorInput => {
                SAVE_BUILD_TEST
            }
            EditKind::PrivateBody | EditKind::GenericInline | EditKind::TestOnly => SAVE_TEST,
        };
        sequence.push(ScheduledEdit {
            index,
            kind,
            target_file: archetype.target_for(kind),
            revision,
            feature_flag,
            requests,
        });
    }
    sequence
}

const fn archetype_salt(archetype: ProjectArchetype) -> u32 {
    match archetype {
        ProjectArchetype::SingleCrate => 0x101,
        ProjectArchetype::MultiCrateOrderBook => 0x202,
        ProjectArchetype::GenericHeavy => 0x303,
        ProjectArchetype::MacroAndGenerated => 0x404,
        ProjectArchetype::ManyIntegrationTests => 0x505,
    }
}

const fn kind_slot(kind: EditKind) -> usize {
    match kind {
        EditKind::PrivateBody => 0,
        EditKind::WhitespacePosition => 1,
        EditKind::GenericInline => 2,
        EditKind::PublicApi => 3,
        EditKind::TestOnly => 4,
        EditKind::GeneratorInput => 5,
        EditKind::FeatureSelection => 6,
    }
}

fn replace_marker_line(source: &str, prefix: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(source.len() + 16);
    for line in source.lines() {
        if line.starts_with(prefix) {
            out.push_str(replacement);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn write_file(path: &Path, content: &str) -> Result<(), CrabinaryError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CrabinaryError::io_path("create archetype directory", parent, err))?;
    }
    fs::write(path, content)
        .map_err(|err| CrabinaryError::io_path("write archetype file", path, err))
}

const BUILD_RS_TEMPLATE: &str = r#"use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=gen/input.txt");
    let raw = fs::read_to_string("gen/input.txt").expect("gen/input.txt");
    let value: i64 = raw.trim().parse().expect("integer");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("generated.rs");
    fs::write(out, format!("pub const GEN_VALUE: i64 = {value};\n")).expect("write generated");
}
"#;

fn materialize_single(
    root: &Path,
    name: &str,
    generic_heavy: bool,
    macro_heavy: bool,
    test_count: usize,
) -> Result<(), CrabinaryError> {
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[features]\ndefault = []\nextra-check = []\n"
    );
    write_file(&root.join("Cargo.toml"), &manifest)?;
    write_file(&root.join("build.rs"), BUILD_RS_TEMPLATE)?;
    write_file(&root.join("gen/input.txt"), "0\n")?;
    write_file(
        &root.join("src/private_math.rs"),
        "pub(crate) fn hidden_bias() -> i64 {\n    3\n}\n",
    )?;
    write_file(
        &root.join("src/inline_ops.rs"),
        "#[inline]\npub fn scale_value<const FACTOR: i64>(x: i64) -> i64 {\n    x * FACTOR\n}\n",
    )?;

    let mut extra = String::new();
    if generic_heavy {
        extra.push_str(
            "pub struct Pair<A, B>(pub A, pub B);\nimpl<A: Copy, B: Copy> Pair<A, B> { #[inline] pub fn left(&self) -> A { self.0 } }\n",
        );
    }
    if macro_heavy {
        extra.push_str(
            "macro_rules! fold_sum { ($x:expr) => { $x }; ($x:expr, $($rest:expr),+) => { $x + fold_sum!($($rest),+) }; }\npub fn macro_total(x: i64) -> i64 { fold_sum!(x, 1, 2, 3, -6) }\n",
        );
    }
    let macro_call = if macro_heavy { " + macro_total(x)" } else { "" };
    let generic_call = if generic_heavy {
        " + Pair(0_i64, 1_i64).left()"
    } else {
        ""
    };
    let lib = format!(
        "mod inline_ops;\nmod private_math;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/generated.rs\"));\npub const API_REVISION: u32 = 0;\n{extra}pub fn compute(x: i64) -> i64 {{\n    let bonus = if cfg!(feature = \"extra-check\") {{ 1 }} else {{ 0 }};\n    inline_ops::scale_value::<2>(x) + private_math::hidden_bias() + (GEN_VALUE - GEN_VALUE) + bonus{macro_call}{generic_call}\n}}\n"
    );
    write_file(&root.join("src/lib.rs"), &lib)?;

    for i in 0..test_count {
        let test_src = format!(
            "#[test]\nfn int_case_{i}() {{\n    assert!({name}::compute({val}) >= 11);\n}}\n",
            val = i + 4
        );
        write_file(&root.join(format!("tests/int_{i}.rs")), &test_src)?;
    }
    Ok(())
}

fn materialize_order_book(root: &Path) -> Result<(), CrabinaryError> {
    write_file(
        &root.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"book\", \"sim\"]\n",
    )?;
    write_file(
        &root.join("book/Cargo.toml"),
        "[package]\nname = \"book\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ndefault = []\nextra-check = []\n",
    )?;
    write_file(&root.join("book/build.rs"), BUILD_RS_TEMPLATE)?;
    write_file(&root.join("book/gen/input.txt"), "0\n")?;
    write_file(
        &root.join("book/src/private_math.rs"),
        "pub(crate) fn hidden_bias() -> i64 {\n    3\n}\n",
    )?;
    write_file(
        &root.join("book/src/inline_ops.rs"),
        "#[inline]\npub fn scale_value<const FACTOR: i64>(x: i64) -> i64 {\n    x * FACTOR\n}\n",
    )?;
    write_file(
        &root.join("book/src/lib.rs"),
        "mod inline_ops;\nmod private_math;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/generated.rs\"));\npub const API_REVISION: u32 = 0;\npub fn add_qty(x: i64) -> i64 {\n    let bonus = if cfg!(feature = \"extra-check\") { 1 } else { 0 };\n    inline_ops::scale_value::<2>(x) + private_math::hidden_bias() + (GEN_VALUE - GEN_VALUE) + bonus\n}\n",
    )?;
    write_file(
        &root.join("sim/Cargo.toml"),
        "[package]\nname = \"sim\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ndefault = []\nextra-check = [\"book/extra-check\"]\n\n[dependencies]\nbook = { path = \"../book\" }\n",
    )?;
    write_file(
        &root.join("sim/src/lib.rs"),
        "pub fn compute(x: i64) -> i64 {\n    book::add_qty(x)\n}\n",
    )?;
    write_file(
        &root.join("sim/tests/int_a.rs"),
        "#[test]\nfn sim_a() {\n    assert!(sim::compute(4) >= 11);\n}\n",
    )?;
    write_file(
        &root.join("sim/tests/int_b.rs"),
        "#[test]\nfn sim_b() {\n    assert!(sim::compute(6) >= 15);\n}\n",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::process;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("crabinary-arch-{label}-{}-{id}", process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Property: every archetype sequence has length 100, exact Section 9.4 counts, determinism, and distinct archetype order.
    /// Seam: [`generate_edit_sequence`].
    /// Oracle: `SPEC.md` Section 9.4 table (`45, 15, 10, 10, 10, 5, 5`).
    /// Fault: biased edit mix skewing `B6`/`B7` cost measurements or non-reproducible edit schedules.
    /// Probe: altering any count in `EditKind::DISTRIBUTION` fails the per-kind histogram check.
    #[test]
    fn sequence_matches_exact_section_9_4_distribution_and_is_deterministic() {
        let spec_archetypes = [
            ProjectArchetype::SingleCrate,
            ProjectArchetype::MultiCrateOrderBook,
            ProjectArchetype::GenericHeavy,
            ProjectArchetype::MacroAndGenerated,
            ProjectArchetype::ManyIntegrationTests,
        ];
        assert_eq!(ProjectArchetype::ALL, spec_archetypes);
        let spec_distribution = [
            (EditKind::PrivateBody, 45_usize),
            (EditKind::WhitespacePosition, 15),
            (EditKind::GenericInline, 10),
            (EditKind::PublicApi, 10),
            (EditKind::TestOnly, 10),
            (EditKind::GeneratorInput, 5),
            (EditKind::FeatureSelection, 5),
        ];
        let mut prev_kinds: Option<Vec<EditKind>> = None;
        for archetype in spec_archetypes {
            let seq_a = generate_edit_sequence(archetype, 0x5eed);
            let seq_b = generate_edit_sequence(archetype, 0x5eed);
            assert_eq!(seq_a, seq_b);
            assert_eq!(seq_a.len(), 100);

            let mut counts: HashMap<EditKind, usize> = HashMap::new();
            for (idx, edit) in seq_a.iter().enumerate() {
                assert_eq!(edit.index, idx);
                assert_ne!(edit.requests, []);
                *counts.entry(edit.kind).or_insert(0) += 1;
            }
            for (kind, expected) in spec_distribution {
                assert_eq!(counts.get(&kind).copied().unwrap_or(0), expected);
            }
            let kinds: Vec<EditKind> = seq_a.iter().map(|e| e.kind).collect();
            if let Some(prev) = &prev_kinds {
                assert_ne!(prev, &kinds);
            }
            prev_kinds = Some(kinds);
        }
    }

    #[test]
    fn private_trials_share_the_edit_and_start_each_operation_from_save() {
        use EditRequestKind::{Build, Save, Test};

        for project in ProjectArchetype::ALL {
            let mut total = 0;
            for seed in [1, 2, 3] {
                let mut count = 0;
                for edit in generate_edit_sequence(project, seed) {
                    if edit.kind != EditKind::PrivateBody {
                        assert_eq!(edit.private_latency_trials(), None);
                        continue;
                    }
                    let [test, build] = edit.private_latency_trials().unwrap();
                    assert_eq!(test, edit);
                    assert_eq!(test.requests, [Save, Test]);
                    assert_eq!(build.requests, [Save, Build]);
                    let requests = test.requests;
                    assert_eq!(ScheduledEdit { requests, ..build }, test);
                    count += 1;
                }
                assert_eq!(count, 45);
                total += count;
            }
            assert_eq!(total, 135);
        }
    }

    /// Property: all five archetypes materialize and each of the 100 edits updates its designated target file.
    /// Seam: [`ProjectArchetype::materialize`] and [`ProjectArchetype::apply_edit`].
    /// Oracle: `SPEC.md` Section 9.4 five-archetype layout and per-revision expected marker presence.
    /// Fault: broken relative paths or no-op edits causing false zero-work benchmark timings.
    /// Probe: dropping the `write_file` call in `EditKind::PublicApi` leaves `API_REVISION` stale.
    #[test]
    fn all_five_archetypes_materialize_and_apply_all_100_edits() {
        for archetype in ProjectArchetype::ALL {
            let root = temp_root(archetype.name());
            archetype.materialize(&root).unwrap();
            let seq = generate_edit_sequence(archetype, 11);
            let mut last_private_body =
                String::from("pub(crate) fn hidden_bias() -> i64 {\n    3\n}\n");
            let mut last_leading_blanks = 0_usize;
            for edit in &seq {
                let touched = archetype.apply_edit(&root, edit).unwrap();
                let text = fs::read_to_string(&touched).unwrap();
                match edit.kind {
                    EditKind::PrivateBody => {
                        let actual_blanks = text.bytes().take_while(|&b| b == b'\n').count();
                        assert_eq!(actual_blanks, last_leading_blanks);
                        assert!(text.contains(&format!("let step = {}_i64;", edit.revision)));
                        last_private_body = text.trim_start_matches('\n').to_owned();
                    }
                    EditKind::WhitespacePosition => {
                        let expected_blanks = usize::try_from(edit.revision % 5 + 1).unwrap();
                        let actual_blanks = text.bytes().take_while(|&b| b == b'\n').count();
                        assert_eq!(actual_blanks, expected_blanks);
                        assert_eq!(text.trim_start_matches('\n'), last_private_body);
                        last_leading_blanks = actual_blanks;
                    }
                    EditKind::GenericInline => {
                        assert!(
                            text.contains(&format!("(x + {} - {})", edit.revision, edit.revision))
                        );
                    }
                    EditKind::PublicApi => {
                        assert!(text.contains(&format!(
                            "pub const API_REVISION: u32 = {};",
                            edit.revision
                        )));
                    }
                    EditKind::TestOnly => {
                        assert!(text.contains(&format!("fn check_round_{}()", edit.revision)));
                    }
                    EditKind::GeneratorInput => {
                        assert_eq!(text, format!("{}\n", edit.revision));
                    }
                    EditKind::FeatureSelection => {
                        assert!(text.contains("[package]"));
                        match edit.feature_flag {
                            Some(flag) => {
                                assert!(text.contains(&format!("default = [\"{flag}\"]")));
                            }
                            None => {
                                assert!(text.contains("default = []"));
                            }
                        }
                    }
                }
            }
            let _ = fs::remove_dir_all(&root);
        }
    }

    /// Property: consecutive feature-selection edits toggle `default = ["extra-check"]` and `default = []` in the target manifest.
    /// Seam: [`ProjectArchetype::apply_edit`] for [`EditKind::FeatureSelection`].
    /// Oracle: alternating `feature_flag` values in [`generate_edit_sequence`].
    /// Fault: no-op `FeatureSelection` branch leaves `Cargo.toml` unchanged across all five feature edits.
    /// Probe: removing the manifest rewrite keeps `default = []` on revision 1.
    #[test]
    fn feature_selection_edits_toggle_manifest_defaults() {
        let root = temp_root("feature-toggle");
        ProjectArchetype::SingleCrate.materialize(&root).unwrap();
        let edits: Vec<ScheduledEdit> = generate_edit_sequence(ProjectArchetype::SingleCrate, 11)
            .into_iter()
            .filter(|e| e.kind == EditKind::FeatureSelection)
            .collect();
        assert_eq!(edits.len(), 5);
        for edit in edits {
            let touched = ProjectArchetype::SingleCrate
                .apply_edit(&root, &edit)
                .unwrap();
            let text = fs::read_to_string(&touched).unwrap();
            if edit.feature_flag == Some("extra-check") {
                assert!(text.contains("default = [\"extra-check\"]"));
            } else {
                assert!(text.contains("default = []"));
            }
        }
        let _ = fs::remove_dir_all(&root);
    }
}
