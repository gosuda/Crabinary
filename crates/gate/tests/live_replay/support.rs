//! Live corpus and compiler-role binary setup for `gate` integration tests.

use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::Pin;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(crate) const ADAPTER_HEX: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(crate) const STAGE_VERSION: &str = "0.1.73";
pub(crate) const MANIFEST_REL: &str = "crates/gate/corpus/manifest.json";
pub(crate) const EPOCHS_REL: &str = "crates/gate/corpus/epochs.json";
pub(crate) const GRANTS_REL: &str = "crates/crabinary/grants.json";
pub(crate) const CORE_CAP: &str = "generate.core";

const SCRUBBED_CARGO_ENV: [&str; 8] = [
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "OUT_DIR",
    "CARGO_BUILD_TARGET",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

fn reset_dir(dir: &Path) -> io::Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)
}

pub(crate) struct TempTree {
    root: PathBuf,
    tools: PathBuf,
}

impl TempTree {
    pub(crate) fn new(label: &str) -> io::Result<TempTree> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let base = std::env::temp_dir();
        let root = base.join(format!("live-replay-{pid}-{seq}-{label}"));
        let tools = base.join(format!("live-replay-tools-{pid}-{seq}-{label}"));
        reset_dir(&root)?;
        reset_dir(&tools)?;
        Ok(TempTree { root, tools })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    pub(crate) fn write(&self, rel: &str, contents: &str) -> io::Result<Digest> {
        let full = self.root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full, contents)?;
        Ok(Digest::of(contents.as_bytes()))
    }

    pub(crate) fn read_string(&self, rel: &str) -> io::Result<String> {
        fs::read_to_string(self.root.join(rel))
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.tools);
    }
}

fn pin_tool(name: &str) -> PathBuf {
    platform::artifact::toolchain_executable(&platform::host::pin_directory(), name)
}

fn pinned_path_env() -> io::Result<OsString> {
    let mut entries = vec![platform::host::pin_directory().join("bin")];
    if let Some(existing) = std::env::var_os("PATH") {
        entries.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(entries).map_err(io::Error::other)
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
    tree.write(
        "stage/demo-0.1.0/src/main.rs",
        "#![no_main]\n#[unsafe(no_mangle)]\npub extern \"C\" fn main(_argc: i32, _argv: *const *const u8) -> i32 {\n    demo::answer().wrapping_sub(42)\n}\n",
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
    let lock_out = Command::new(pin_tool("cargo"))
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

fn configured_adapter(repo_root: &Path) -> io::Result<Option<PathBuf>> {
    let Some(raw) = std::env::var_os("CRABINARY_ADAPTER_PATH").filter(|val| !val.is_empty()) else {
        return Ok(None);
    };
    let candidate = PathBuf::from(raw);
    let resolved = if candidate.is_absolute() || candidate.exists() {
        candidate
    } else {
        repo_root.join(candidate)
    };
    if !has_sidecar(&resolved) {
        return Err(io::Error::other(format!(
            "missing adapter or .sha256 sidecar at {}",
            resolved.display()
        )));
    }
    resolved.canonicalize().map(Some)
}

fn resolve_adapter(repo_root: &Path) -> io::Result<PathBuf> {
    if let Some(found) = configured_adapter(repo_root)? {
        return Ok(found);
    }
    let out = Command::new("sh")
        .arg(repo_root.join("scripts/build_adapter"))
        .current_dir(repo_root)
        .env("PATH", pinned_path_env()?)
        .output()?;
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .rev()
        .find_map(|entry| entry.strip_prefix("adapter "))
        .ok_or_else(|| io::Error::other("build_adapter printed no adapter line"))?;
    let (_, path) = line
        .split_once(' ')
        .ok_or_else(|| io::Error::other("malformed adapter line"))?;
    Path::new(path).canonicalize()
}

fn install_fresh_crab_bytes() -> io::Result<Vec<u8>> {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let adapter = resolve_adapter(&repo_root)?;
    let stage = TempTree::new("stage")?;
    let mut command = Command::new(pin_tool("cargo"));
    command
        .args(["install", "--path"])
        .arg(repo_root.join("crates/crabinary"))
        .args(["--bin", "crab", "--all-features", "--debug"])
        .args(["--locked", "--offline", "--force", "--no-track", "--root"])
        .arg(stage.path())
        .current_dir(&repo_root)
        .env("PATH", pinned_path_env()?)
        .env("CRABINARY_ADAPTER_PATH", adapter);
    for key in SCRUBBED_CARGO_ENV {
        command.env_remove(key);
    }
    command.env_remove("RUSTC");
    let out = command.output()?;
    assert!(out.status.success(), "{out:?}");
    let installed = stage
        .path()
        .join("bin")
        .join(platform::artifact::executable_name("crab"));
    fs::read(installed)
}

fn fresh_crab_bytes() -> io::Result<&'static [u8]> {
    static CRAB_BYTES: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    let ready =
        CRAB_BYTES.get_or_init(|| install_fresh_crab_bytes().map_err(|err| err.to_string()));
    ready
        .as_deref()
        .map_err(|message| io::Error::other(message.clone()))
}

fn staged_gate(tree: &TempTree) -> io::Result<PathBuf> {
    let gate_dst = tree.tools.join(platform::artifact::executable_name("gate"));
    if gate_dst.is_file() {
        return Ok(gate_dst);
    }
    let crab_dst = tree.tools.join(platform::artifact::executable_name("crab"));
    fs::write(&crab_dst, fresh_crab_bytes()?)?;
    platform::fs::mark_executable(&crab_dst)?;
    fs::copy(env!("CARGO_BIN_EXE_gate"), &gate_dst)?;
    platform::fs::mark_executable(&gate_dst)?;
    Ok(gate_dst)
}

pub(crate) fn run_gate(tree: &TempTree, args: &[&str]) -> io::Result<Output> {
    let gate = staged_gate(tree)?;
    Command::new(gate)
        .args(args)
        .current_dir(tree.path())
        .env("CRABINARY_STORE", tree.path().join("store"))
        .env("XDG_STATE_HOME", tree.path().join("state"))
        .env("CRABINARY_ADAPTER_PATH", tree.path().join("adapter.so"))
        .output()
}
