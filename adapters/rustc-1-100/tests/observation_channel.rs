//! Proves the `CRABINARY_OBSERVE_FILE` compiler observation channel through the real
//! `crabinary-rustc-1-100 --ipc` worker process.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use crabinary_engine::adapter::{
    CodegenPath, CompileUnitRequest, CompiledResponse, ConfigId, DevPolicyVersion, FallbackReason,
    PassMask, SavedDisk, SnapshotHash, UnitId,
};
use crabinary_engine::codegen_policy::AdapterClient;
use crabinary_engine::wire::{StrListView, WireWriter};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const OBSERVE_ENV: &str = "CRABINARY_OBSERVE_FILE";
const PASS_LETTERS: [&str; 5] = ["B", "A", "C", "D", "E"];
const SOURCE: &str = r"
fn helper(values: &[u32], index: usize) -> u32 {
    if index < values.len() { values[index] + 1 } else { 0 }
}

fn main() {
    let values = [1_u32, 2, 3];
    let total: u32 = (0..3).map(|index| helper(&values, index)).sum();
    std::process::exit(if total == 9 { 0 } else { 1 });
}
";

struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> TestResult<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("crabinary-observe-{name}-{}-{id}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn write_source(&self, file: &str) -> TestResult<PathBuf> {
        let path = self.dir.join(file);
        fs::write(&path, SOURCE)?;
        Ok(path)
    }

    fn observe_file(&self) -> PathBuf {
        self.dir.join("observe.log")
    }

    fn out_dir(&self) -> PathBuf {
        self.dir.join("out")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn unit() -> UnitId {
    UnitId(SnapshotHash::from_bytes([0x41; 32]))
}

fn utf8(path: &Path) -> TestResult<&str> {
    path.to_str()
        .ok_or_else(|| format!("non-UTF-8 path {}", path.display()).into())
}

fn str_list<'a>(
    base: &[&str],
    items: &[&str],
    buf: &'a mut Vec<u8>,
) -> TestResult<StrListView<'a>> {
    let mut writer = WireWriter::new(buf);
    for item in base.iter().chain(items) {
        writer.write_str(item)?;
    }
    let count = u32::try_from(base.len() + items.len())?;
    Ok(StrListView::from_raw(count, buf)?)
}

struct Inputs<'a> {
    name: &'a str,
    crate_type: &'a str,
    args: &'a [&'a str],
    externs: &'a [&'a str],
    env_pairs: StrListView<'a>,
}

impl<'a> Inputs<'a> {
    fn binary(args: &'a [&'a str]) -> Self {
        Self {
            name: "observed",
            crate_type: "--crate-type=bin",
            args,
            externs: &[],
            env_pairs: StrListView::EMPTY,
        }
    }
}

fn compile_through_worker(
    fixture: &Fixture,
    src: &Path,
    codegen_path: CodegenPath,
    extra_args: &[&str],
) -> TestResult<CompiledResponse> {
    compile_with_inputs(fixture, src, codegen_path, &Inputs::binary(extra_args))
}

fn compile_with_inputs(
    fixture: &Fixture,
    src: &Path,
    codegen_path: CodegenPath,
    inputs: &Inputs<'_>,
) -> TestResult<CompiledResponse> {
    let observe = fixture.observe_file();
    let out = fixture.out_dir();
    let bin = Path::new(env!("CARGO_BIN_EXE_crabinary-rustc-1-100"));
    let mut client = AdapterClient::spawn_with_env(
        bin,
        &[
            (OBSERVE_ENV, utf8(&observe)?),
            ("CRABINARY_ADAPTER_BIN", utf8(bin)?),
        ],
    )?;
    let mut args_buf = Vec::new();
    let mut extern_buf = Vec::new();
    let response = client.compile_unit(&CompileUnitRequest {
        unit_id: unit(),
        config_id: ConfigId(SnapshotHash::from_bytes([0x42; 32])),
        snapshot: SavedDisk(SnapshotHash::from_bytes([0x43; 32])),
        crate_name: inputs.name,
        crate_root: utf8(src)?,
        out_dir: utf8(&out)?,
        emit_kind: "link",
        sysroot: None,
        codegen_path,
        rustc_args: str_list(
            &["--edition=2024", inputs.crate_type],
            inputs.args,
            &mut args_buf,
        )?,
        extern_rlibs: str_list(&[], inputs.externs, &mut extern_buf)?,
        env_pairs: inputs.env_pairs,
        repack_svh: None,
        dev_queries: None,
        check_only: false,
    })?;
    client.shutdown()?;
    if !response.success {
        return Err(format!("compile failed: {}", response.stderr).into());
    }
    Ok(response)
}

fn records(observe: &Path) -> TestResult<Vec<Vec<String>>> {
    let text = fs::read_to_string(observe)?;
    Ok(text
        .lines()
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect())
}

fn of_kind<'a>(all: &'a [Vec<String>], kind: &str) -> Vec<&'a [String]> {
    all.iter()
        .filter(|record| record[0] == kind)
        .map(Vec::as_slice)
        .collect()
}

fn config_field<'a>(record: &'a [String], key: &str) -> Option<&'a str> {
    record
        .iter()
        .skip(3)
        .find_map(|field| field.strip_prefix(key)?.strip_prefix('='))
}

fn only_config(all: &[Vec<String>]) -> &[String] {
    let configs = of_kind(all, "config");
    assert_eq!(configs.len(), 1, "exactly one config record per compile");
    configs[0]
}

fn dev_policy(passes: PassMask) -> CodegenPath {
    CodegenPath::DevPolicy {
        version: DevPolicyVersion::V1,
        passes,
    }
}

#[test]
fn dev_policy_compile_emits_every_pass_dispatch_and_one_config() -> TestResult {
    let fixture = Fixture::new("dev-all")?;
    let src = fixture.write_source("main.rs")?;
    let passes = PassMask::ALL;
    compile_through_worker(&fixture, &src, dev_policy(passes), &[])?;

    let all = records(&fixture.observe_file())?;
    let config = only_config(&all);
    assert_eq!(config[1], unit().0.to_string());
    assert_eq!(config[2], format!("dev-policy/v1/mask={}", passes.bits()));
    assert_eq!(config_field(config, "override"), Some("installed"));

    let mut passes_seen = of_kind(&all, "pass");
    let entries = of_kind(&all, "entry");
    let mut results: Vec<_> = passes_seen.iter().map(|row| &row[1..5]).collect();
    let mut starts: Vec<_> = entries.iter().map(|row| &row[1..]).collect();
    starts.sort_unstable();
    results.sort_unstable();
    assert_eq!(starts, results);
    for letter in PASS_LETTERS {
        let hits: Vec<_> = passes_seen.iter().filter(|r| r[2] == letter).collect();
        assert_ne!(hits.len(), 0, "no pass record for pass {letter}");
        for record in hits {
            assert_eq!(record.len(), 6, "pass record grammar: {record:?}");
            assert_eq!(record[1], unit().0.to_string());
            assert_eq!(record[4], passes.bits().to_string());
            assert!(matches!(record[5].as_str(), "0" | "1"));
            assert_ne!(record[3], "", "pass record without a def path");
        }
    }
    fs::remove_file(fixture.observe_file())?;
    compile_through_worker(&fixture, &src, dev_policy(passes), &["--error-format=json"])?;
    let json = records(&fixture.observe_file())?;
    let json_config = only_config(&json);
    assert_eq!(json_config[2], config[2]);
    assert_eq!(config_field(json_config, "override"), Some("installed"));
    let mut json_passes = of_kind(&json, "pass");
    passes_seen.sort_unstable();
    json_passes.sort_unstable();
    assert_eq!(
        json_passes, passes_seen,
        "JSON diagnostics changed pass dispatch"
    );
    Ok(())
}

#[test]
fn worker_dispatches_only_for_dependency_paths_backed_by_externs() -> TestResult {
    let leaf = Fixture::new("leaf")?;
    let middle = Fixture::new("middle")?;
    let app = Fixture::new("app")?;
    let dev = dev_policy(PassMask::ALL);
    let json = "--error-format=json";
    let leaf_src = leaf.dir.join("lib.rs");
    fs::write(&leaf_src, "pub fn answer() -> u32 { 42 }")?;
    compile_with_inputs(
        &leaf,
        &leaf_src,
        dev,
        &Inputs {
            name: "leaf",
            crate_type: "--crate-type=rlib",
            args: &[json],
            externs: &[],
            env_pairs: StrListView::EMPTY,
        },
    )?;
    let leaf_rlib = leaf.out_dir().join("libleaf.rlib");
    let leaf_dir = format!("-Ldependency={}", utf8(&leaf.out_dir())?);
    let middle_src = middle.dir.join("lib.rs");
    fs::write(&middle_src, "pub fn answer() -> u32 { leaf::answer() }")?;
    let direct = compile_with_inputs(
        &middle,
        &middle_src,
        dev,
        &Inputs {
            name: "middle",
            crate_type: "--crate-type=rlib",
            args: &[json, &leaf_dir],
            externs: &["leaf", utf8(&leaf_rlib)?],
            env_pairs: StrListView::EMPTY,
        },
    )?;
    assert_eq!(direct.codegen_path, dev);
    let middle_rlib = middle.out_dir().join("libmiddle.rlib");
    let middle_dir = format!("-Ldependency={}", utf8(&middle.out_dir())?);
    let src = app.dir.join("main.rs");
    fs::write(&src, "fn main() { assert_eq!(middle::answer(), 42); }")?;
    let compile = |args: &[&str]| {
        compile_with_inputs(
            &app,
            &src,
            dev,
            &Inputs {
                externs: &["middle", utf8(&middle_rlib)?],
                ..Inputs::binary(args)
            },
        )
    };
    let response = compile(&[json, &middle_dir, &leaf_dir])?;
    assert_eq!(response.codegen_path, dev);
    let all = records(&app.observe_file())?;
    assert_eq!(
        config_field(only_config(&all), "override"),
        Some("installed")
    );
    assert!(of_kind(&all, "pass").iter().any(|row| row[2] == "E"));
    assert!(
        process::Command::new(app.out_dir().join("observed"))
            .status()?
            .success()
    );

    fs::remove_file(app.observe_file())?;
    fs::copy(&leaf_rlib, app.dir.join("libunrelated.rlib"))?;
    let unrelated = format!("-Ldependency={}", utf8(&app.dir)?);
    let response = compile(&[json, &middle_dir, &leaf_dir, &unrelated])?;
    assert_eq!(
        response.codegen_path,
        CodegenPath::Reference(FallbackReason::UnclassifiedFlag)
    );
    let all = records(&app.observe_file())?;
    assert_eq!(config_field(only_config(&all), "override"), Some("absent"));
    assert_eq!(of_kind(&all, "pass"), Vec::<&[String]>::new());
    Ok(())
}

#[test]
fn single_pass_mask_records_only_that_pass_letter() -> TestResult {
    let fixture = Fixture::new("single-c")?;
    let src = fixture.write_source("main.rs")?;
    let passes = PassMask::PASS_C;
    compile_through_worker(&fixture, &src, dev_policy(passes), &[])?;

    let all = records(&fixture.observe_file())?;
    let passes_seen = of_kind(&all, "pass");
    assert_ne!(passes_seen.len(), 0, "pass C produced no records");
    let entries = of_kind(&all, "entry");
    assert_eq!(entries.len(), passes_seen.len());
    assert!(entries.iter().all(|row| row[2] == "C"));
    for record in &passes_seen {
        assert_eq!(record[2], "C", "masked-out pass dispatched: {record:?}");
        assert_eq!(record[4], passes.bits().to_string());
    }
    let config = only_config(&all);
    assert_eq!(config[2], format!("dev-policy/v1/mask={}", passes.bits()));
    Ok(())
}

#[test]
fn reference_route_records_override_absent_and_no_pass_records() -> TestResult {
    let dev = dev_policy(PassMask::ALL);
    let json = "--error-format=json";
    for (route, args, expected) in [
        (
            CodegenPath::Reference(FallbackReason::PolicyDisabled),
            &[][..],
            "reference/policy-disabled",
        ),
        (
            CodegenPath::Reference(FallbackReason::ReleaseProfile),
            &[json][..],
            "reference/release-profile",
        ),
        (
            dev,
            &[json, "-Copt-level=1"][..],
            "reference/user-opt-level-override",
        ),
        (
            dev,
            &["--error-format=short"][..],
            "reference/unclassified-flag",
        ),
    ] {
        let fixture = Fixture::new("reference")?;
        let src = fixture.write_source("main.rs")?;
        compile_through_worker(&fixture, &src, route, args)?;
        let all = records(&fixture.observe_file())?;
        assert!(
            of_kind(&all, "pass").is_empty(),
            "{expected} dispatched a pass"
        );
        assert_eq!(of_kind(&all, "entry"), Vec::<&[String]>::new());
        let config = only_config(&all);
        assert_eq!(config[2], expected);
        assert_eq!(config_field(config, "override"), Some("absent"));
    }
    Ok(())
}

#[test]
fn config_reports_the_route_left_after_resolve_fallback() -> TestResult {
    let fixture = Fixture::new("fallback")?;
    let src = fixture.write_source("build.rs")?;
    compile_through_worker(&fixture, &src, dev_policy(PassMask::ALL), &[])?;

    let all = records(&fixture.observe_file())?;
    assert_eq!(
        of_kind(&all, "pass").len(),
        0,
        "fallback route dispatched a pass"
    );
    let config = only_config(&all);
    assert_eq!(config[2], "reference/host-build-script");
    assert_eq!(config_field(config, "override"), Some("absent"));
    Ok(())
}

#[test]
fn project_environment_cannot_select_the_observation_sink() -> TestResult {
    let fixture = Fixture::new("project-env")?;
    let forbidden = fixture.dir.join("project.log");
    let src = fixture.dir.join("main.rs");
    fs::write(
        &src,
        r#"fn main() { print!("{}", env!("CRABINARY_OBSERVE_FILE")); }"#,
    )?;
    for value in ["relative", utf8(&forbidden)?] {
        let mut bytes = Vec::new();
        let mut writer = WireWriter::new(&mut bytes);
        writer.write_str(OBSERVE_ENV)?;
        writer.write_str(value)?;
        compile_with_inputs(
            &fixture,
            &src,
            dev_policy(PassMask::ALL),
            &Inputs {
                env_pairs: StrListView::from_raw(2, &bytes)?,
                ..Inputs::binary(&[])
            },
        )?;
        let output = process::Command::new(fixture.out_dir().join("observed")).output()?;
        assert!(output.status.success());
        assert_eq!(output.stdout, value.as_bytes());
        assert!(!forbidden.try_exists()?);
    }
    let all = records(&fixture.observe_file())?;
    assert_eq!(of_kind(&all, "config").len(), 2);
    assert_eq!(of_kind(&all, "session").len(), 2);
    Ok(())
}

#[test]
fn real_dev_and_test_entries_follow_each_single_pass_omission() -> TestResult {
    let bits = [
        PassMask::PASS_B,
        PassMask::PASS_A,
        PassMask::PASS_C,
        PassMask::PASS_D,
        PassMask::PASS_E,
    ];
    for args in [&[][..], &["--test"][..]] {
        for (omitted, bit) in bits.into_iter().enumerate() {
            let fixture = Fixture::new("ablation")?;
            let src = fixture.dir.join("main.rs");
            fs::write(
                &src,
                format!("{SOURCE}\n#[test] fn exercise() {{ assert_eq!(helper(&[1], 0), 2); }}"),
            )?;
            let passes = PassMask::ALL.without(bit);
            compile_through_worker(&fixture, &src, dev_policy(passes), args)?;
            let all = records(&fixture.observe_file())?;
            let expected: Vec<_> = PASS_LETTERS
                .into_iter()
                .filter(|letter| *letter != PASS_LETTERS[omitted])
                .collect();
            let entered: Vec<_> = of_kind(&all, "entry")
                .into_iter()
                .filter(|row| row[3].rsplit("::").next() == Some("helper"))
                .map(|row| row[2].as_str())
                .collect();
            assert_eq!(entered, expected, "{args:?}, omitted {bit:?}");
        }
    }
    Ok(())
}

#[test]
fn one_block_body_skips_bounds_pass_entry_and_result() -> TestResult {
    let fixture = Fixture::new("one-block")?;
    let src = fixture.dir.join("main.rs");
    fs::write(
        &src,
        r#"const _: () = assert!(option_env!("CRABINARY_OBSERVE_FILE").is_none());
fn main() {}"#,
    )?;
    let passes = PassMask::PASS_D.union(PassMask::PASS_E);
    compile_through_worker(&fixture, &src, dev_policy(passes), &[])?;
    let all = records(&fixture.observe_file())?;
    for kind in ["entry", "pass"] {
        let records = of_kind(&all, kind);
        assert!(
            records
                .iter()
                .any(|row| row[2] == "E" && row[3].rsplit("::").next() == Some("main"))
        );
        assert!(
            records
                .iter()
                .all(|row| row[2] != "D" || row[3].rsplit("::").next() != Some("main"))
        );
    }
    Ok(())
}

#[test]
fn release_config_and_resolved_session_share_compiled_input_identity() -> TestResult {
    let fixture = Fixture::new("release")?;
    let src = fixture.write_source("main.rs")?;
    compile_through_worker(
        &fixture,
        &src,
        CodegenPath::Reference(FallbackReason::ReleaseProfile),
        &[
            "-Copt-level=3",
            "-Ctarget-cpu=x86-64",
            "-Ctarget-feature=+sse4.2",
        ],
    )?;
    let all = records(&fixture.observe_file())?;
    let config = only_config(&all);
    let sessions = of_kind(&all, "session");
    assert_eq!(sessions.len(), 1);
    let session = sessions[0];
    let digest = SnapshotHash::hash_bytes(SOURCE.as_bytes()).to_string();
    for row in [config, session] {
        assert_eq!(row[1], unit().0.to_string());
        assert_eq!(row[2], "reference/release-profile");
        assert_eq!(config_field(row, "input-digest"), Some(digest.as_str()));
        assert_eq!(config_field(row, "opt-level"), Some("Aggressive"));
        assert_eq!(
            config_field(row, "target"),
            Some("x86_64-unknown-linux-gnu")
        );
        assert_eq!(config_field(row, "target-cpu"), Some("x86-64"));
        assert!(config_field(row, "target-features").is_some_and(|v| v.contains("sse4.2")));
    }
    assert_eq!(config_field(config, "override"), Some("absent"));
    assert_eq!(config_field(config, "target-features"), Some("+sse4.2"));
    assert!(config_field(session, "target-features").is_some_and(|v| v.contains("sse2")));
    assert_eq!(of_kind(&all, "entry"), Vec::<&[String]>::new());
    assert_eq!(of_kind(&all, "pass"), Vec::<&[String]>::new());
    Ok(())
}
