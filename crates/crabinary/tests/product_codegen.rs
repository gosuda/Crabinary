//! End-to-end `ProductCode` codegen, `.comment` distinction, miss reporting and restart fallback tests.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const CONTROL_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
];

const CORE_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.core\"],",
    "\"capability\":\"generate.core\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ProductCode\"}\n",
);

const EXECUTABLE_SOURCE: &[u8] = concat!(
    "#![no_main]\n",
    "#[inline(never)]\n",
    "fn twice(value: i32) -> i32 { value.wrapping_mul(2) }\n",
    "#[unsafe(no_mangle)]\n",
    "pub extern \"C\" fn main() -> i32 { twice(21) }\n",
)
.as_bytes();

fn temp_dir(name: &str) -> io::Result<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

fn base_command(cwd: &Path, store: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .current_dir(cwd)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", store);
    for variable in CONTROL_VARIABLES {
        command.env_remove(variable);
    }
    command
}

fn run_with_input(command: &mut Command, input: Option<&[u8]>) -> io::Result<Output> {
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let (Some(bytes), Some(mut pipe)) = (input, child.stdin.take()) {
        pipe.write_all(bytes)?;
    }
    child.wait_with_output()
}

fn object_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "o") {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn has_rustc_comment(objects: &[PathBuf]) -> io::Result<bool> {
    for obj in objects {
        let comments = platform::object::elf_comment_strings(obj)?;
        if comments
            .iter()
            .any(|line| line.starts_with("rustc version "))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn compile_forced_bin(
    work_dir: &Path,
    store: &Path,
    src: &Path,
    lane: &str,
    candidate: Option<&[u8]>,
) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    fs::create_dir_all(work_dir)?;
    let bin = work_dir.join("app");
    let mut cmd = base_command(work_dir, store);
    cmd.args([
        "--crate-name",
        "app",
        "--crate-type",
        "bin",
        "--edition",
        "2024",
        "-C",
        "panic=abort",
    ])
    .arg("-o")
    .arg(&bin)
    .arg(src)
    .env("CRABINARY_FORCE_LANE", lane);
    if candidate.is_some() {
        cmd.env("CRABINARY_CANDIDATE_FD", "0");
    }
    let output = run_with_input(&mut cmd, candidate)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let objs = object_files(work_dir)?;
    assert_ne!(objs.len(), 0);
    Ok((bin, objs))
}

fn check_forced_product_executable_runs_and_distinguishes_elf_comments() -> io::Result<()> {
    let root = temp_dir("product-bin-and-comments")?;
    let store = root.join("store");
    let src = root.join("main.rs");
    fs::write(&src, EXECUTABLE_SOURCE)?;
    let (prod_bin, prod_objs) = compile_forced_bin(
        &root.join("prod"),
        &store,
        &src,
        "ProductCode",
        Some(CORE_CANDIDATE.as_bytes()),
    )?;
    let run_status = Command::new(&prod_bin).status()?;
    assert_eq!(run_status.code(), Some(42));
    assert!(!has_rustc_comment(&prod_objs)?);

    let (_, ref_objs) = compile_forced_bin(&root.join("ref"), &store, &src, "ReferenceCode", None)?;
    assert!(has_rustc_comment(&ref_objs)?);
    Ok(())
}

fn check_forced_capability_miss_emits_canonical_json_and_removes_outputs() -> io::Result<()> {
    let root = temp_dir("product-forced-miss")?;
    let store = root.join("store");
    let src = root.join("lib.rs");
    let out_rlib = root.join("libsample.rlib");
    let out_dep = root.join("libsample.d");
    fs::write(&src, b"pub fn answer() -> u32 { 42 }\n")?;

    let mut cmd = base_command(&root, &store);
    cmd.args([
        "--crate-name",
        "sample",
        "--crate-type",
        "rlib",
        "--edition",
        "2024",
        "-C",
        "embed-bitcode=no",
        "--emit=link,dep-info",
    ])
    .arg("-o")
    .arg(&out_rlib)
    .arg(&src)
    .env("CRABINARY_FORCE_LANE", "ProductCode")
    .env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_with_input(&mut cmd, Some(CORE_CANDIDATE.as_bytes()))?;
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("{\"miss\":{\"capability\":\"generate.unwind\","),
        "{stderr}"
    );
    assert!(!out_rlib.exists());
    assert!(!out_dep.exists());
    Ok(())
}

fn check_unforced_miss_records_restart_entry_and_completes_on_reference_lane() -> io::Result<()> {
    let root = temp_dir("product-unforced-restart")?;
    let store = root.join("store");
    let src = root.join("lib.rs");
    let out_rlib = root.join("libsample.rlib");
    fs::write(&src, b"pub fn answer() -> u32 { 42 }\n")?;

    let mut cmd = base_command(&root, &store);
    cmd.args([
        "--crate-name",
        "sample",
        "--crate-type",
        "rlib",
        "--edition",
        "2024",
    ])
    .arg("-o")
    .arg(&out_rlib)
    .arg(&src);
    let first = run_with_input(&mut cmd, None)?;
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    assert!(out_rlib.is_file());
    assert!(store.join("restart").is_dir());

    fs::remove_file(&out_rlib)?;
    let second = run_with_input(&mut cmd, None)?;
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    assert!(out_rlib.is_file());
    Ok(())
}

#[test]
fn forced_product_executable_runs_and_distinguishes_elf_comments() -> io::Result<()> {
    check_forced_product_executable_runs_and_distinguishes_elf_comments()
}

#[test]
fn forced_capability_miss_emits_canonical_json_and_removes_outputs() -> io::Result<()> {
    check_forced_capability_miss_emits_canonical_json_and_removes_outputs()
}

#[test]
fn unforced_miss_records_restart_entry_and_completes_on_reference_lane() -> io::Result<()> {
    check_unforced_miss_records_restart_entry_and_completes_on_reference_lane()
}
