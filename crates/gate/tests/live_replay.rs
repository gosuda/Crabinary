//! Live end-to-end tests of shipped `gate run` authority promotion and
//! `Kind::Crate` forced `ProductCode` replay.
#![cfg(target_os = "linux")]

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, ExpectedBindings, Grant};
use receipt::keys::Pin;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct TempTree(PathBuf);

impl TempTree {
    fn new(label: &str) -> io::Result<TempTree> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("live-replay-{}-{seq}-{label}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        Ok(TempTree(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, contents: &str) -> io::Result<Digest> {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full, contents)?;
        Ok(Digest::of(contents.as_bytes()))
    }

    fn read_string(&self, rel: &str) -> io::Result<String> {
        fs::read_to_string(self.0.join(rel))
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pin_dir() -> io::Result<PathBuf> {
    let home = platform::host::rustup_home()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing rustup home"))?;
    Ok(platform::host::pin_in(home))
}

fn current_pin() -> io::Result<Pin> {
    let rustc = platform::artifact::toolchain_executable(&pin_dir()?, "rustc");
    let out = Command::new(rustc).arg("-vV").output()?;
    assert!(out.status.success());
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn write_vendored_extdep(tree: &TempTree) -> io::Result<PathBuf> {
    let toml = "[package]\nname = \"extdep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    let lib = concat!(
        "#[inline(never)]\npub fn base() -> i32 { 5 }\n",
        "#[inline(never)]\npub fn bonus() -> i32 { 2 }\n",
        "pub fn host_only_box() -> Box<i32> { Box::new(99) }\n",
    );
    let toml_hex = tree
        .write("crates/gate/corpus/vendor/extdep/Cargo.toml", toml)?
        .to_hex();
    let lib_hex = tree
        .write("crates/gate/corpus/vendor/extdep/src/lib.rs", lib)?
        .to_hex();
    let zero = "0".repeat(64);
    let checksum = format!(
        r#"{{"files":{{"Cargo.toml":"{toml_hex}","src/lib.rs":"{lib_hex}"}},"package":"{zero}"}}"#
    );
    tree.write(
        "crates/gate/corpus/vendor/extdep/.cargo-checksum.json",
        &checksum,
    )?;
    tree.path().join("crates/gate/corpus/vendor").canonicalize()
}

fn write_demo_helper_and_manifest(tree: &TempTree) -> io::Result<()> {
    tree.write(
        "stage/demo-0.1.0/leaf/Cargo.toml",
        "[package]\nname = \"leaf\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ntest = false\n[dependencies]\nextdep = \"0.1.0\"\n",
    )?;
    tree.write(
        "stage/demo-0.1.0/leaf/src/lib.rs",
        "#[inline(never)]\npub fn seed() -> i32 { extdep::base().wrapping_add(10) }\n",
    )?;
    tree.write(
        "stage/demo-0.1.0/helper/Cargo.toml",
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ntest = false\n[dependencies]\nleaf = { path = \"../leaf\" }\n",
    )?;
    tree.write(
        "stage/demo-0.1.0/helper/src/lib.rs",
        "#[inline(never)]\npub fn compute(extra: i32) -> i32 { leaf::seed().wrapping_add(25).wrapping_add(extra) }\n",
    )?;
    tree.write(
        "stage/demo-0.1.0/Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ntest = false\n[[bin]]\nname = \"demo\"\npath = \"src/main.rs\"\ntest = false\n[dependencies]\nextdep = \"0.1.0\"\nhelper = { path = \"helper\" }\n[[test]]\nname = \"smoke\"\npath = \"tests/smoke.rs\"\nharness = false\n[workspace]\n",
    )?;
    Ok(())
}

fn write_demo_targets(tree: &TempTree) -> io::Result<()> {
    tree.write(
        "stage/demo-0.1.0/build.rs",
        concat!(
            "fn main() {\n",
            "    let flag = Box::new(\"from_build_script\");\n",
            "    println!(\"cargo:rustc-check-cfg=cfg(from_build_script)\");\n",
            "    println!(\"cargo:rustc-cfg={flag}\");\n",
            "}\n",
        ),
    )?;
    tree.write(
        "stage/demo-0.1.0/src/lib.rs",
        "#[cfg(from_build_script)]\npub fn answer() -> i32 { helper::compute(extdep::bonus()) }\n",
    )?;
    tree.write(
        "stage/demo-0.1.0/src/main.rs",
        concat!(
            "#![no_main]\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn main(_argc: i32, _argv: *const *const u8) -> i32 {\n",
            "    demo::answer().wrapping_sub(42)\n",
            "}\n",
        ),
    )?;
    tree.write(
        "stage/demo-0.1.0/tests/smoke.rs",
        concat!(
            "#![no_main]\n",
            "unsafe extern \"C\" { fn access(path: *const u8, mode: i32) -> i32; }\n",
            "#[unsafe(no_mangle)]\n",
            "pub extern \"C\" fn main(_argc: i32, _argv: *const *const u8) -> i32 {\n",
            "    if demo::answer() != 42 { return 1; }\n",
            "    let exe = concat!(env!(\"CARGO_BIN_EXE_demo\"), \"\\0\");\n",
            "    if unsafe { access(exe.as_ptr(), 1) } != 0 { return 2; }\n",
            "    0\n",
            "}\n",
        ),
    )?;
    Ok(())
}

fn generate_demo_lockfile(tree: &TempTree, vendor: &Path) -> TestResult<String> {
    let stage_pkg = tree.path().join("stage/demo-0.1.0");
    let vendor_json = sonic_rs::to_string(&vendor.display().to_string())?;
    let cargo = platform::artifact::toolchain_executable(&pin_dir()?, "cargo");
    let lock_out = Command::new(cargo)
        .args(["generate-lockfile", "--offline"])
        .args(["--config", "source.crates-io.replace-with=\"corpus\""])
        .arg("--config")
        .arg(format!("source.corpus.directory={vendor_json}"))
        .current_dir(&stage_pkg)
        .env("CARGO_HOME", tree.path().join("stage-home"))
        .output()?;
    assert!(lock_out.status.success(), "{lock_out:?}");

    let lock_dir = tree.path().join("crates/gate/corpus/locks");
    fs::create_dir_all(&lock_dir)?;
    let lock_path = lock_dir.join("demo-0.1.0.lock");
    fs::copy(stage_pkg.join("Cargo.lock"), &lock_path)?;
    fs::remove_file(stage_pkg.join("Cargo.lock"))?;
    Ok(Digest::of(&fs::read(&lock_path)?).to_hex())
}

fn archive_demo_crate(tree: &TempTree) -> io::Result<String> {
    let crate_dir = tree.path().join("crates/gate/corpus/crates");
    fs::create_dir_all(&crate_dir)?;
    let crate_path = crate_dir.join("demo-0.1.0.crate");
    let tar_out = Command::new("tar")
        .arg("-czf")
        .arg(&crate_path)
        .arg("-C")
        .arg(tree.path().join("stage"))
        .arg("demo-0.1.0")
        .output()?;
    assert!(tar_out.status.success(), "{tar_out:?}");
    Ok(Digest::of(&fs::read(&crate_path)?).to_hex())
}

fn package_demo_crate(tree: &TempTree, vendor: &Path) -> TestResult<(String, String)> {
    write_demo_helper_and_manifest(tree)?;
    write_demo_targets(tree)?;
    let lock_hex = generate_demo_lockfile(tree, vendor)?;
    let crate_hex = archive_demo_crate(tree)?;
    Ok((crate_hex, lock_hex))
}

fn generated_program(seed: usize) -> String {
    let rec = format!("panic-location\\tgenerated/{seed}.rs\\t1\\t1\\n");
    let len = format!("panic-location\tgenerated/{seed}.rs\t1\t1\n").len();
    format!(
        "#![no_main]\nunsafe extern \"C\" {{ fn write(fd: i32, buf: *const u8, count: usize) -> isize; }}\n#[unsafe(no_mangle)]\npub extern \"C\" fn main(_c: i32, _v: *const *const u8) -> i32 {{ let msg = b\"{rec}\"; let _ = unsafe {{ write(1, msg.as_ptr(), {len}) }}; {seed}i32.wrapping_sub({seed}) }}\n"
    )
}

fn write_generated_cases(
    tree: &TempTree,
    case_entries: &mut Vec<String>,
    pop_entries: &mut Vec<String>,
) -> io::Result<()> {
    for seed in 0..20 {
        let rel = format!("generated/{seed}.rs");
        let src = generated_program(seed);
        let hex = tree
            .write(&format!("crates/gate/corpus/{rel}"), &src)?
            .to_hex();
        case_entries.push(format!(
            r#"{{"capabilities":["generate.core","generate.unwind"],"digest":"{hex}","exclusion":null,"id":"{rel}","kind":"generated","path":"{rel}"}}"#
        ));
        pop_entries.push(format!(r#"{{"exclusion":null,"id":"{rel}"}}"#));
    }
    Ok(())
}

fn build_live_corpus(tree: &TempTree, crate_caps: &str) -> TestResult<(Digest, Digest)> {
    let vendor = write_vendored_extdep(tree)?;
    let (crate_hex, lock_hex) = package_demo_crate(tree, &vendor)?;
    let mut case_entries = vec![format!(
        r#"{{"capabilities":[{crate_caps}],"digest":"{crate_hex}","exclusion":null,"id":"crates/demo-0.1.0.crate","kind":"crate","lock":"locks/demo-0.1.0.lock","lock_digest":"{lock_hex}","path":"crates/demo-0.1.0.crate"}}"#
    )];
    let mut pop_entries = vec![r#"{"exclusion":null,"id":"crates/demo-0.1.0.crate"}"#.to_owned()];
    write_generated_cases(tree, &mut case_entries, &mut pop_entries)?;

    let manifest_json = format!(r#"{{"cases":[{}]}}"#, case_entries.join(","));
    let pop_json = format!(
        r#"{{"capability":"generate.core","cases":[{}],"kind":"population","version":1}}"#,
        pop_entries.join(",")
    );
    write_corpus_metadata(tree, &manifest_json, &pop_json)?;
    Ok((
        canonical::digest_json(manifest_json.as_bytes())?,
        canonical::digest_json(pop_json.as_bytes())?,
    ))
}

fn write_corpus_metadata(tree: &TempTree, manifest_json: &str, pop_json: &str) -> io::Result<()> {
    tree.write("crates/gate/corpus/manifest.json", manifest_json)?;
    tree.write("crates/gate/corpus/population/generate.core.json", pop_json)?;
    tree.write(
        "crates/gate/corpus/stage_versions.json",
        r#"{"generate":"0.1.71"}"#,
    )?;
    tree.write("crates/gate/corpus/epochs.json", "{}")?;
    tree.write("crates/crabinary/grants.json", r#"{"rows":[]}"#)?;
    Ok(())
}

fn run_gate(tree: &TempTree, args: &[&str]) -> io::Result<Output> {
    let gate = Path::new(env!("CARGO_BIN_EXE_gate"));
    let bin_dir = gate.parent().unwrap_or_else(|| Path::new("."));
    let crab = bin_dir.join(platform::artifact::executable_name("crab"));
    assert!(crab.is_file(), "missing crab binary at {}", crab.display());
    Command::new(gate)
        .args(args)
        .current_dir(tree.path())
        .env("CRABINARY_STORE", tree.path().join("store"))
        .output()
}

fn verify_granted_epoch(
    tree: &TempTree,
    manifest_digest: Digest,
    pop_digest: Digest,
    epoch: u64,
) -> TestResult {
    assert_eq!(
        tree.read_string("crates/gate/corpus/epochs.json")?,
        format!(r#"{{"generate.core":{epoch}}}"#)
    );
    let pin = current_pin()?;
    let core: Capability = "generate.core".parse()?;
    let binding = Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        manifest_digest,
        pop_digest,
        "0.1.71".to_owned(),
        epoch,
    );
    let expected = ExpectedBindings::new([(core.clone(), binding.clone())]);
    let table_bytes = fs::read(tree.path().join("crates/crabinary/grants.json"))?;
    let grants = Grant::parse(&table_bytes, &pin, &expected)?;
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].capability(), &core);
    assert_eq!(grants[0].binding(), &binding);
    Ok(())
}

#[test]
fn live_gate_run_promotes_verifies_withdraws_and_regrants_multi_unit_crate() -> TestResult {
    check_live_promote_verify_withdraw_regrant()
}

fn check_live_promote_verify_withdraw_regrant() -> TestResult {
    let tree = TempTree::new("promote")?;
    let (manifest_digest, pop_digest) =
        build_live_corpus(&tree, r#""generate.core","generate.unwind""#)?;
    let results = tree.path().join("results");
    let results_str = results.to_string_lossy().into_owned();

    let first = run_gate(
        &tree,
        &[
            "run",
            "--results",
            &results_str,
            "crates/gate/corpus/manifest.json",
            "generate.core",
        ],
    )?;
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    verify_granted_epoch(&tree, manifest_digest, pop_digest, 1)?;
    assert_eq!(fs::read_dir(&results)?.count(), 21);

    check_verify_and_regrant(&tree, &results_str, manifest_digest, pop_digest)
}

fn check_verify_and_regrant(
    tree: &TempTree,
    results_str: &str,
    manifest_digest: Digest,
    pop_digest: Digest,
) -> TestResult {
    let verify = run_gate(
        tree,
        &[
            "run",
            "--verify-authority",
            "--results",
            results_str,
            "crates/gate/corpus/manifest.json",
            "generate.core",
        ],
    )?;
    assert_eq!(verify.status.code(), Some(0), "{verify:?}");

    let withdraw = run_gate(tree, &["reconcile", "--withdraw-only", "generate.core"])?;
    assert_eq!(withdraw.status.code(), Some(0), "{withdraw:?}");
    assert_eq!(
        tree.read_string("crates/crabinary/grants.json")?,
        r#"{"rows":[]}"#
    );

    let regrant = run_gate(
        tree,
        &[
            "run",
            "--results",
            results_str,
            "crates/gate/corpus/manifest.json",
            "generate.core",
        ],
    )?;
    assert_eq!(regrant.status.code(), Some(0), "{regrant:?}");
    verify_granted_epoch(tree, manifest_digest, pop_digest, 2)
}

#[test]
fn live_gate_run_crate_capability_miss_records_fallback_and_writes_no_authority() -> TestResult {
    check_live_crate_capability_miss()
}

fn check_live_crate_capability_miss() -> TestResult {
    let tree = TempTree::new("fallback")?;
    build_live_corpus(&tree, r#""generate.core""#)?;
    let failed = run_gate(
        &tree,
        &["run", "crates/gate/corpus/manifest.json", "generate.core"],
    )?;
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("kind-fallback"), "{stderr}");
    assert_eq!(tree.read_string("crates/gate/corpus/epochs.json")?, "{}");
    assert_eq!(
        tree.read_string("crates/crabinary/grants.json")?,
        r#"{"rows":[]}"#
    );
    Ok(())
}
