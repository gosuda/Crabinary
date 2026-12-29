//! Live corpus and compiler-role binary setup for `gate` integration tests.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::Pin;

#[path = "../../src/cargo_compat/layout.rs"]
mod cargo_layout;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(crate) const ADAPTER_HEX: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(crate) const STAGE_VERSION: &str = "0.1.74";
pub(crate) const MANIFEST_REL: &str = "crates/gate/corpus/manifest.json";
pub(crate) const EPOCHS_REL: &str = "crates/gate/corpus/epochs.json";
pub(crate) const GRANTS_REL: &str = "crates/crabinary/grants.json";
pub(crate) const CORE_CAP: &str = "generate.core";

const SCRUBBED_CARGO_ENV: [&str; 8] = [
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "OUT_DIR",
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

const DEMO_SMOKE_SRC: &str = r#"#![no_main]
#[repr(C)] struct Argv(*const u8, *const u8);
unsafe extern "C" { fn fork() -> i32; fn execv(p: *const u8, a: *const *const u8) -> i32; fn waitpid(pid: i32, st: *mut i32, opt: i32) -> i32; fn _exit(c: i32); }
#[unsafe(no_mangle)]
pub extern "C" fn main(_c: i32, _v: *const *const u8) -> i32 {
    if demo::answer() != 42 { return 1; }
    let exe = concat!(env!("CARGO_BIN_EXE_demo"), "\0").as_ptr();
    let argv = Argv(exe, 0usize as *const u8);
    let pid = unsafe { fork() };
    if pid < 0 { return 2; }
    if pid == 0 { unsafe { execv(exe, (&raw const argv) as *const *const u8); _exit(127); } return 127; }
    let mut st: i32 = -1;
    if unsafe { waitpid(pid, &raw mut st, 0) } != pid { return 3; }
    if (st & 0x7f) != 0 || ((st >> 8) & 0xff) != 0 { return 4; }
    0
}
"#;

pub(crate) struct TempTree(PathBuf);

impl TempTree {
    pub(crate) fn new(label: &str) -> io::Result<TempTree> {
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

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn write(&self, rel: &str, contents: &str) -> io::Result<Digest> {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full, contents)?;
        Ok(Digest::of(contents.as_bytes()))
    }

    pub(crate) fn read_string(&self, rel: &str) -> io::Result<String> {
        fs::read_to_string(self.0.join(rel))
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pin_tool(name: &str) -> PathBuf {
    platform::artifact::toolchain_executable(&platform::host::pin_directory(), name)
}

pub(crate) fn current_pin() -> io::Result<Pin> {
    let out = Command::new(pin_tool("rustc")).arg("-vV").output()?;
    assert!(out.status.success());
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn write_vendored_extdep(tree: &TempTree) -> io::Result<PathBuf> {
    let toml = "[package]\nname = \"extdep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    let lib = "#[inline(never)]\npub fn base() -> i32 { 5 }\n#[inline(never)]\npub fn bonus() -> i32 { 2 }\n";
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
        "fn main() {\n    println!(\"cargo:rustc-check-cfg=cfg(from_build_script)\");\n    println!(\"cargo:rustc-cfg=from_build_script\");\n}\n",
    )?;
    tree.write(
        "stage/demo-0.1.0/src/lib.rs",
        "#[cfg(from_build_script)]\npub fn answer() -> i32 { helper::compute(extdep::bonus()) }\n",
    )?;
    tree.write("stage/demo-0.1.0/src/main.rs", "#![no_main]\n#![allow(unexpected_cfgs)]\n#[unsafe(no_mangle)]\npub extern \"C\" fn main(_c: i32, _v: *const *const u8) -> i32 {\n    if cfg!(faulty_candidate_bin) { return 9; }\n    demo::answer().wrapping_sub(42)\n}\n")?;
    tree.write("stage/demo-0.1.0/tests/smoke.rs", DEMO_SMOKE_SRC)?;
    Ok(())
}

fn generate_demo_lockfile(tree: &TempTree, vendor: &Path) -> TestResult<String> {
    let stage_pkg = tree.path().join("stage/demo-0.1.0");
    let vendor_json = sonic_rs::to_string(&vendor.display().to_string())?;
    let mut command = Command::new(pin_tool("cargo"));
    command
        .args(["generate-lockfile", "--offline"])
        .args(["--config", "source.crates-io.replace-with=\"corpus\""])
        .arg("--config")
        .arg(format!("source.corpus.directory={vendor_json}"))
        .current_dir(&stage_pkg)
        .env("CARGO_HOME", tree.path().join("stage-home"));
    scrub_nested_cargo_env(&mut command);
    let lock_out = command.output()?;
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

fn write_corpus_metadata(tree: &TempTree, manifest_json: &str, pop_json: &str) -> io::Result<()> {
    tree.write(MANIFEST_REL, manifest_json)?;
    tree.write("crates/gate/corpus/population/generate.core.json", pop_json)?;
    tree.write(
        "crates/gate/corpus/stage_versions.json",
        &format!(r#"{{"generate":"{STAGE_VERSION}"}}"#),
    )?;
    tree.write(EPOCHS_REL, "{}")?;
    tree.write(GRANTS_REL, r#"{"rows":[]}"#)?;
    tree.write("adapter.so.sha256", ADAPTER_HEX)?;
    Ok(())
}

pub(crate) fn build_live_corpus(tree: &TempTree, crate_caps: &str) -> TestResult<(Digest, Digest)> {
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

fn has_sidecar(adapter: &Path) -> bool {
    let mut sidecar = adapter.as_os_str().to_os_string();
    sidecar.push(".sha256");
    adapter.is_file() && Path::new(&sidecar).is_file()
}

fn configured_adapter(repo_root: &Path) -> Option<PathBuf> {
    let raw = std::env::var_os("CRABINARY_ADAPTER_PATH").filter(|val| !val.is_empty())?;
    let candidate = PathBuf::from(raw);
    [candidate.clone(), repo_root.join(candidate)]
        .into_iter()
        .find(|path| has_sidecar(path))
}

fn pinned_search_path() -> io::Result<std::ffi::OsString> {
    let pin_bin = platform::host::pin_directory().join("bin");
    platform::artifact::executable_search_path_with_first(&pin_bin).map_err(io::Error::other)
}

fn scrub_nested_cargo_env(command: &mut Command) {
    for key in SCRUBBED_CARGO_ENV {
        command.env_remove(key);
    }
}

fn resolve_adapter(repo_root: &Path) -> io::Result<PathBuf> {
    if let Some(found) = configured_adapter(repo_root) {
        return found.canonicalize();
    }
    let out = Command::new("sh")
        .arg(repo_root.join("scripts/build_adapter"))
        .current_dir(repo_root)
        .env("PATH", pinned_search_path()?)
        .output()?;
    assert!(out.status.success(), "{out:?}");
    repo_root
        .join("target/adapter/reference_1_101.so")
        .canonicalize()
}

fn apply_layout_args(command: &mut Command, layout: &cargo_layout::TargetLayout) {
    command.arg("--target-dir").arg(&layout.target_dir);
    match layout.profile_dir.to_str() {
        Some("debug") => {}
        Some("release") => {
            command.arg("--release");
        }
        _ => {
            command.arg("--profile").arg(&layout.profile_dir);
        }
    }
    if let Some(triple) = &layout.target {
        command.arg("--target").arg(triple);
    } else {
        command.env_remove("CARGO_BUILD_TARGET");
    }
}

pub(crate) fn refresh_crab_with(
    cargo: &Path,
    repo_root: &Path,
    adapter: &Path,
    gate: &Path,
    crab: &Path,
) -> io::Result<()> {
    let layout = cargo_layout::target_layout(gate)?;
    let mut command = Command::new(cargo);
    command
        .args([
            "build",
            "-p",
            "crabinary",
            "--bin",
            "crab",
            "--locked",
            "--offline",
        ])
        .arg("--manifest-path")
        .arg(repo_root.join("Cargo.toml"))
        .current_dir(repo_root)
        .env("PATH", pinned_search_path()?)
        .env("CRABINARY_ADAPTER_PATH", adapter);
    scrub_nested_cargo_env(&mut command);
    apply_layout_args(&mut command, &layout);
    let out = command.output()?;
    assert!(out.status.success(), "{out:?}");
    assert!(crab.is_file(), "missing crab binary at {}", crab.display());
    Ok(())
}

fn build_crab_sibling(gate: &Path, crab: &Path) -> io::Result<()> {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let adapter = resolve_adapter(&repo_root)?;
    refresh_crab_with(&pin_tool("cargo"), &repo_root, &adapter, gate, crab)
}

pub(crate) fn verified_crab_sibling() -> PathBuf {
    static CRAB_READY: OnceLock<Result<(), String>> = OnceLock::new();
    let gate = Path::new(env!("CARGO_BIN_EXE_gate"));
    let crab = gate.with_file_name(platform::artifact::executable_name("crab"));
    let ready =
        CRAB_READY.get_or_init(|| build_crab_sibling(gate, &crab).map_err(|err| err.to_string()));
    assert!(ready.is_ok(), "{ready:?}");
    crab
}

pub(crate) fn run_gate_binary(gate: &Path, tree: &TempTree, args: &[&str]) -> io::Result<Output> {
    Command::new(gate)
        .args(args)
        .current_dir(tree.path())
        .env("CRABINARY_STORE", tree.path().join("store"))
        .env("XDG_STATE_HOME", tree.path().join("state"))
        .env("CRABINARY_ADAPTER_PATH", tree.path().join("adapter.so"))
        .output()
}

pub(crate) fn run_gate(tree: &TempTree, args: &[&str]) -> io::Result<Output> {
    let _ = verified_crab_sibling();
    run_gate_binary(Path::new(env!("CARGO_BIN_EXE_gate")), tree, args)
}
