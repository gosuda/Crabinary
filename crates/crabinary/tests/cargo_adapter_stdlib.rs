//! End-to-end regression for clustered Cargo release flags and linked standard-library receipt archives.
#![cfg(unix)]

use std::fs;
use std::io::{self};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::Pin;
use receipt::receipt::Receipt;
use receipt::request::{CommandRequest, RequestDigest};
use receipt::snapshot::Saved;

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("adapter-stdlib-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn current_pin() -> io::Result<Pin> {
    let compiler =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    let out = Command::new(compiler).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn read_canonical_receipt(path: &Path) -> io::Result<Receipt<Saved>> {
    let bytes = fs::read(path)?;
    let parsed: Receipt<Saved> = canonical::from_slice(&bytes).map_err(io::Error::other)?;
    let round_trip = canonical::to_vec(&parsed).map_err(io::Error::other)?;
    assert_eq!(round_trip, bytes);
    Ok(parsed)
}

fn command_receipt_path(pkg: &Path, args: &[&str], profile: &str) -> io::Result<PathBuf> {
    let os_args: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
    let target_dir = pkg.join("target");
    let req = RequestDigest::of(&CommandRequest {
        command: "build",
        args: &os_args,
        cwd: pkg,
        workspace: pkg,
        target_dir: &target_dir,
        profile,
        pin: current_pin()?,
    })?;
    Ok(target_dir
        .join("crabinary/receipts")
        .join(format!("{}.json", req.digest().to_hex())))
}

fn write_streaming_spammer_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("spammer_app");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"spammer_app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(pkg.join("src/main.rs"), "fn main() {}\n")?;
    Ok(pkg)
}

fn run_crab(pkg: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .output()
}

fn assert_ok_exit(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn unit_receipt_text(path: &Path) -> io::Result<Option<String>> {
    if path.extension().is_none_or(|ext| ext != "json") {
        return Ok(None);
    }
    let text = fs::read_to_string(path)?;
    Ok(text.contains("\"kind\":\"unit\"").then_some(text))
}

fn find_first_unit_receipt_text(receipts_dir: &Path) -> io::Result<(PathBuf, String)> {
    for entry in fs::read_dir(receipts_dir)? {
        let path = entry?.path();
        if let Some(text) = unit_receipt_text(&path)? {
            return Ok((path, text));
        }
    }
    Err(io::Error::other("missing unit receipt"))
}

fn build_release_variants(pkg: &Path, state: &Path, store: &Path) -> io::Result<()> {
    assert_ok_exit(&run_crab(
        pkg,
        state,
        store,
        &["build", "--release", "--offline"],
    )?);
    assert_ok_exit(&run_crab(
        pkg,
        state,
        store,
        &["build", "-qr", "--offline"],
    )?);
    Ok(())
}

fn validated_unit_json(pkg: &Path) -> io::Result<String> {
    let qr_receipt = command_receipt_path(pkg, &["-qr", "--offline"], "release")?;
    let _ = read_canonical_receipt(&qr_receipt)?;
    let (_, unit_json) = find_first_unit_receipt_text(&pkg.join("target/crabinary/receipts"))?;
    Ok(unit_json)
}

fn assert_stdlib_receipt_contents(unit_json: &str) {
    assert!(unit_json.contains("\"libstd-"), "{unit_json}");
    assert!(unit_json.contains("\"libcore-"), "{unit_json}");
    assert!(!unit_json.contains("\"libtest-"), "{unit_json}");
    assert!(!unit_json.contains("\"libproc_macro-"), "{unit_json}");
}

fn check_clustered_short_release_and_linked_stdlib() -> io::Result<()> {
    let root = fixture_dir("clustered-release")?;
    let pkg = write_streaming_spammer_project(&root)?;
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    build_release_variants(&pkg, &state, &store)?;
    assert_stdlib_receipt_contents(&validated_unit_json(&pkg)?);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn clustered_short_release_flag_and_linked_stdlib_archives_validate() -> io::Result<()> {
    check_clustered_short_release_and_linked_stdlib()
}
