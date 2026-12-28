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

const REFERENCE_CORE_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.core\"],",
    "\"capability\":\"generate.core\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ReferenceCode\"}\n",
);

const EXECUTABLE_SOURCE: &[u8] = concat!(
    "#![no_main]\n",
    "#[inline(never)]\n",
    "fn twice(value: i32) -> i32 { value.wrapping_mul(2) }\n",
    "#[unsafe(no_mangle)]\n",
    "pub extern \"C\" fn main() -> i32 { twice(21) }\n",
)
.as_bytes();

const TARGET_FEATURE_SOURCE: &[u8] = concat!(
    "#![no_main]\n",
    "#[unsafe(no_mangle)]\n",
    "pub extern \"C\" fn main() -> i32 {\n",
    "    if cfg!(target_feature = \"avx2\") { 42 } else { 7 }\n",
    "}\n",
)
.as_bytes();

const PROC_MACRO_SOURCE: &[u8] = concat!(
    "extern crate proc_macro;\n",
    "use proc_macro::TokenStream;\n",
    "use std::fs::OpenOptions;\n",
    "use std::io::Write;\n",
    "#[proc_macro]\n",
    "pub fn count_expand(_input: TokenStream) -> TokenStream {\n",
    "    if let Ok(path) = std::env::var(\"CRAB_TEST_MACRO_LOG\") {\n",
    "        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {\n",
    "            let _ = writeln!(f, \"expanded\");\n",
    "        }\n",
    "    }\n",
    "    \"pub fn value() -> u32 { 42 }\".parse().unwrap()\n",
    "}\n",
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
    extra_args: &[&str],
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
    .args(extra_args)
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
        &[],
        Some(CORE_CANDIDATE.as_bytes()),
    )?;
    assert_eq!(Command::new(&prod_bin).status()?.code(), Some(42));
    assert!(!has_rustc_comment(&prod_objs)?);

    let (_, ref_objs) = compile_forced_bin(
        &root.join("ref"),
        &store,
        &src,
        "ReferenceCode",
        &[],
        Some(REFERENCE_CORE_CANDIDATE.as_bytes()),
    )?;
    assert!(has_rustc_comment(&ref_objs)?);

    let mut unauth_ref = base_command(&root, &store);
    unauth_ref
        .args([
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
        .arg(root.join("unauth"))
        .arg(&src)
        .env("CRABINARY_FORCE_LANE", "ReferenceCode");
    let unauth_out = run_with_input(&mut unauth_ref, None)?;
    assert_eq!(unauth_out.status.code(), Some(101), "{unauth_out:?}");
    let stderr = String::from_utf8_lossy(&unauth_out.stderr);
    assert!(
        stderr.starts_with("{\"miss\":{\"capability\":\"generate.core\","),
        "{stderr}"
    );
    Ok(())
}

fn check_forced_capability_miss_emits_canonical_json_and_removes_outputs() -> io::Result<()> {
    let root = temp_dir("product-forced-miss")?;
    let store = root.join("store");
    let src = root.join("lib.rs");
    let out_rlib = root.join("libsample.rlib");
    let out_dep = root.join("libsample.d");
    fs::write(&src, b"pub fn answer() -> u32 { 42 }\n")?;
    fs::write(&out_rlib, b"previous-good-rlib")?;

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
    assert_eq!(fs::read(&out_rlib)?, b"previous-good-rlib");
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
        "-C",
        "panic=abort",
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

fn check_target_features_agree_across_product_and_reference_lanes() -> io::Result<()> {
    let root = temp_dir("product-target-features")?;
    let store = root.join("store");
    let src = root.join("main.rs");
    fs::write(&src, TARGET_FEATURE_SOURCE)?;
    let flags = ["-C", "target-feature=+avx2"];
    let (prod_bin, _) = compile_forced_bin(
        &root.join("prod"),
        &store,
        &src,
        "ProductCode",
        &flags,
        Some(CORE_CANDIDATE.as_bytes()),
    )?;
    let (ref_bin, _) = compile_forced_bin(
        &root.join("ref"),
        &store,
        &src,
        "ReferenceCode",
        &flags,
        Some(REFERENCE_CORE_CANDIDATE.as_bytes()),
    )?;
    assert_eq!(Command::new(&prod_bin).status()?.code(), Some(42));
    assert_eq!(Command::new(&ref_bin).status()?.code(), Some(42));
    Ok(())
}

fn check_unforced_unwind_preselects_reference_without_repeating_proc_macro() -> io::Result<()> {
    let root = temp_dir("product-unwind-proc-macro")?;
    let store = root.join("store");
    let macro_src = root.join("pm.rs");
    let macro_so = root.join("libpm.so");
    fs::write(&macro_src, PROC_MACRO_SOURCE)?;
    let mut pm_cmd = base_command(&root, &store);
    pm_cmd
        .args([
            "--crate-name",
            "pm",
            "--crate-type",
            "proc-macro",
            "--edition",
            "2024",
        ])
        .arg("-o")
        .arg(&macro_so)
        .arg(&macro_src);
    let pm_out = run_with_input(&mut pm_cmd, None)?;
    assert_eq!(pm_out.status.code(), Some(0), "{pm_out:?}");

    let user_src = root.join("user.rs");
    let user_rlib = root.join("libuser.rlib");
    let log_file = root.join("macro.log");
    fs::write(&user_src, b"extern crate pm;\npm::count_expand!();\n")?;
    let mut user_cmd = base_command(&root, &store);
    user_cmd
        .args([
            "--crate-name",
            "user",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
            "--extern",
        ])
        .arg(format!("pm={}", macro_so.display()))
        .arg("-o")
        .arg(&user_rlib)
        .arg(&user_src)
        .env("CRAB_TEST_MACRO_LOG", &log_file);
    let user_out = run_with_input(&mut user_cmd, None)?;
    assert_eq!(user_out.status.code(), Some(0), "{user_out:?}");
    let lines = fs::read_to_string(&log_file)?;
    assert_eq!(lines.lines().count(), 1, "{lines}");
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

#[test]
fn target_features_agree_across_product_and_reference_lanes() -> io::Result<()> {
    check_target_features_agree_across_product_and_reference_lanes()
}

#[test]
fn unforced_unwind_preselects_reference_without_repeating_proc_macro() -> io::Result<()> {
    check_unforced_unwind_preselects_reference_without_repeating_proc_macro()
}
