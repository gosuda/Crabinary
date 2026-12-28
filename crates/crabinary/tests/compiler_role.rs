//! Compiler-role authority and no-store adapter loading through the built `crab` executable.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::canonical;
use receipt::receipt::Receipt;
use receipt::snapshot::Saved;

#[path = "compiler_role/support.rs"]
mod compiler_role_support;

use compiler_role_support::{
    CONTROL_VARIABLES, adapter_output_command, check_damaged_adapter_copy_is_not_repaired,
    first_file, role_command, role_command_with_panic, role_temp_dir, run_with_stdin,
};

const MISMATCHED_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.core\"],",
    "\"capability\":\"generate.core\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ReferenceCode\"}\n",
);

#[cfg(any(target_os = "linux", target_os = "macos"))]
const VALID_PRODUCT_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.core\"],",
    "\"capability\":\"generate.core\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ProductCode\"}\n",
);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const INLINE_ASM_SOURCE: &str = concat!(
    "pub fn answer() -> u32 {\n",
    "    unsafe { core::arch::asm!(\"nop\", options(nomem, nostack)); }\n",
    "    42\n",
    "}\n",
);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const INLINE_ASM_REFERENCE_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.inline-asm\"],",
    "\"capability\":\"generate.inline-asm\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ReferenceCode\"}\n",
);

fn check_print_query_matches_the_pinned_rustc_without_loading_the_adapter() -> io::Result<()> {
    let cwd = role_temp_dir("role-print-query")?;
    let receipts_dir = cwd.join("receipts");
    fs::create_dir_all(&receipts_dir)?;
    let damaged = cwd.join("damaged-adapter.so");
    fs::write(&damaged, b"tampered")?;
    let args = ["--print=cfg"];
    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(&cwd)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_ADAPTER_COPY", &damaged)
        .env("CRABINARY_RECEIPTS", &receipts_dir)
        .output()?;
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    let reference = Command::new(pinned).args(args).output()?;
    assert_eq!(output.status.code(), reference.status.code());
    assert_eq!(output.stdout, reference.stdout);
    assert_eq!(output.stderr, reference.stderr);
    assert_ne!(output.stdout.as_slice(), b"");
    assert!(fs::read_dir(&receipts_dir)?.next().is_none());
    Ok(())
}

#[test]
fn print_query_matches_the_pinned_rustc_without_loading_the_adapter() -> io::Result<()> {
    check_print_query_matches_the_pinned_rustc_without_loading_the_adapter()
}

fn check_unforced_role_rejects_candidate_descriptor() -> io::Result<()> {
    let cwd = role_temp_dir("role-unforced-candidate-fd")?;
    let source_path = cwd.join("lib.rs");
    let output_rlib = cwd.join("libsample.rlib");
    fs::write(&source_path, b"pub fn answer() -> u32 { 42 }\n")?;
    let mut command = role_command(&cwd, &source_path, &output_rlib);
    command.env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_with_stdin(&mut command, Some(b"not-read\n"))?;
    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("crab: EffectFailed: "), "{stderr}");
    assert!(!output_rlib.exists());
    Ok(())
}

fn check_forced_role_rejects_invalid_candidate_authority() -> io::Result<()> {
    let cwd = role_temp_dir("role-forced-invalid-candidate")?;
    let source_path = cwd.join("lib.rs");
    let output_rlib = cwd.join("libsample.rlib");
    fs::write(&source_path, b"pub fn answer() -> u32 { 42 }\n")?;

    let mut missing_fd = role_command(&cwd, &source_path, &output_rlib);
    missing_fd.env("CRABINARY_FORCE_LANE", "ProductCode");
    let missing = run_with_stdin(&mut missing_fd, None)?;
    assert_eq!(missing.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.starts_with("crab: EffectFailed: "), "{stderr}");

    let mut wrong_lane = role_command(&cwd, &source_path, &output_rlib);
    wrong_lane.env("CRABINARY_FORCE_LANE", "ProductCode");
    wrong_lane.env("CRABINARY_CANDIDATE_FD", "0");
    let candidate = MISMATCHED_CANDIDATE.as_bytes();
    let mismatched = run_with_stdin(&mut wrong_lane, Some(candidate))?;
    assert_eq!(mismatched.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&mismatched.stderr);
    assert!(stderr.starts_with("crab: EffectFailed: "), "{stderr}");

    let mut unknown_lane = role_command(&cwd, &source_path, &output_rlib);
    unknown_lane.env("CRABINARY_FORCE_LANE", "OwnFront");
    let invalid = run_with_stdin(&mut unknown_lane, None)?;
    assert_eq!(invalid.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(stderr.starts_with("crab: EffectFailed: "), "{stderr}");
    assert!(!output_rlib.exists());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_adapter_output_fixture(cwd: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let source_path = cwd.join("lib.rs");
    let out_dir = cwd.join("target/debug/out");
    let receipts_dir = cwd.join("target/crabinary/receipts");
    fs::create_dir_all(&out_dir)?;
    fs::create_dir_all(&receipts_dir)?;
    fs::write(&source_path, b"pub fn answer() -> u32 { 42 }\n")?;
    fs::write(out_dir.join("libsample-current.rmeta"), b"stale metadata")?;
    Ok((source_path, out_dir, receipts_dir))
}

fn read_first_receipt_paths(receipts_dir: &Path) -> io::Result<Vec<String>> {
    let receipt_path = first_file(receipts_dir)?;
    let bytes = fs::read(&receipt_path)?;
    let receipt: Receipt<Saved> = canonical::from_slice(&bytes).map_err(io::Error::other)?;
    Ok(receipt
        .outputs()
        .unwrap_or(&[])
        .iter()
        .map(|output| output.path.clone())
        .collect())
}

fn check_unit_receipt_records_only_adapter_reported_outputs() -> io::Result<()> {
    let cwd = role_temp_dir("role-adapter-reported-outputs")?;
    let (source_path, out_dir, receipts_dir) = write_adapter_output_fixture(&cwd)?;
    let mut command = adapter_output_command(&cwd, &source_path, &out_dir, &receipts_dir);
    let output = run_with_stdin(&mut command, None)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let paths = read_first_receipt_paths(&receipts_dir)?;
    assert_eq!(paths, ["debug/out/libsample-current.rlib"]);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_forced_candidate_and_no_store_adapter_copy() -> io::Result<()> {
    let cwd = role_temp_dir("role-forced-and-copy")?;
    let source_path = cwd.join("lib.rs");
    let store_dir = cwd.join("store");
    let forced_out = cwd.join("libforced.rlib");
    fs::write(&source_path, b"pub fn answer() -> u32 { 42 }\n")?;

    let mut forced = role_command(&cwd, &source_path, &forced_out);
    forced.env("CRABINARY_STORE", &store_dir);
    forced.env("CRABINARY_FORCE_LANE", "ProductCode");
    forced.env("CRABINARY_CANDIDATE_FD", "0");
    let candidate = VALID_PRODUCT_CANDIDATE.as_bytes();
    let output = run_with_stdin(&mut forced, Some(candidate))?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(forced_out.is_file());

    let materialized = first_file(&store_dir.join("adapter"))?;
    let copy = cwd.join(format!(
        "adapter-copy{}",
        platform::artifact::DYNAMIC_LIBRARY_EXTENSION
    ));
    fs::copy(&materialized, &copy)?;
    let blocked_store = cwd.join("blocked-store");
    fs::write(&blocked_store, b"not-a-directory")?;

    let copy_out = cwd.join("libcopy.rlib");
    let mut no_store = role_command(&cwd, &source_path, &copy_out);
    no_store.env("CRABINARY_ADAPTER_COPY", &copy);
    no_store.env("CRABINARY_STORE", &blocked_store);
    no_store.env_remove("XDG_CACHE_HOME");
    let copy_run = run_with_stdin(&mut no_store, None)?;
    assert_eq!(copy_run.status.code(), Some(0), "{copy_run:?}");
    assert!(copy_out.is_file());

    check_damaged_adapter_copy_is_not_repaired(&cwd, &source_path, &blocked_store)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn check_forced_reference_projection_failure_permits_matching_grant() -> io::Result<()> {
    let cwd = role_temp_dir("role-forced-reference-projection-abort")?;
    let source_path = cwd.join("lib.rs");
    let output_rlib = cwd.join("libsample.rlib");
    fs::write(&source_path, INLINE_ASM_SOURCE)?;
    let mut command = role_command(&cwd, &source_path, &output_rlib);
    command
        .env("CRABINARY_FORCE_LANE", "ReferenceCode")
        .env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_with_stdin(
        &mut command,
        Some(INLINE_ASM_REFERENCE_CANDIDATE.as_bytes()),
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output_rlib.is_file());
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn check_forced_reference_projection_failure_still_checks_session_grants() -> io::Result<()> {
    let cwd = role_temp_dir("role-forced-reference-projection-grants")?;
    let source_path = cwd.join("lib.rs");
    let output_rlib = cwd.join("libsample.rlib");
    fs::write(&source_path, INLINE_ASM_SOURCE)?;
    let mut command = role_command_with_panic(&cwd, &source_path, &output_rlib, "unwind");
    command
        .env("CRABINARY_FORCE_LANE", "ReferenceCode")
        .env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_with_stdin(
        &mut command,
        Some(INLINE_ASM_REFERENCE_CANDIDATE.as_bytes()),
    )?;
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("generate.unwind"), "{stderr}");
    assert!(!output_rlib.exists());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_forced_product_rejects_reference_only_emit() -> io::Result<()> {
    let cwd = role_temp_dir("role-forced-product-llvm-ir")?;
    let source_path = cwd.join("main.rs");
    let ir_path = cwd.join("app.ll");
    fs::write(&source_path, b"fn main() {}\n")?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .args([
            "--crate-name",
            "app",
            "--crate-type",
            "bin",
            "--edition",
            "2024",
            "-C",
            "panic=abort",
            "--emit",
        ])
        .arg(format!("llvm-ir={}", ir_path.display()))
        .arg(&source_path)
        .current_dir(&cwd)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_FORCE_LANE", "ProductCode")
        .env("CRABINARY_CANDIDATE_FD", "0");
    for variable in CONTROL_VARIABLES {
        if variable != "CRABINARY_FORCE_LANE" && variable != "CRABINARY_CANDIDATE_FD" {
            command.env_remove(variable);
        }
    }
    let output = run_with_stdin(&mut command, Some(VALID_PRODUCT_CANDIDATE.as_bytes()))?;
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    assert!(!ir_path.exists());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn check_missing_store_reports_store_write_failed() -> io::Result<()> {
    let rustup =
        platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup home unavailable"))?;
    let cwd = role_temp_dir("role-missing-store")?;
    let source_path = cwd.join("lib.rs");
    let output_rlib = cwd.join("libmissing.rlib");
    fs::write(&source_path, b"pub fn answer() -> u32 { 42 }\n")?;
    let mut command = role_command(&cwd, &source_path, &output_rlib);
    command.env("RUSTUP_HOME", &rustup);
    command.env_remove("CRABINARY_STORE");
    command.env_remove("XDG_CACHE_HOME");
    command.env_remove("HOME");
    command.env_remove("LOCALAPPDATA");
    let output = run_with_stdin(&mut command, None)?;
    assert_eq!(output.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("crab: StoreWriteFailed: "), "{stderr}");
    assert!(!output_rlib.exists());
    Ok(())
}

#[test]
fn unforced_role_rejects_candidate_descriptor_before_analysis() -> io::Result<()> {
    check_unforced_role_rejects_candidate_descriptor()
}

#[test]
fn forced_role_rejects_missing_or_invalid_candidate_authority() -> io::Result<()> {
    check_forced_role_rejects_invalid_candidate_authority()
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unit_receipt_records_only_adapter_reported_outputs() -> io::Result<()> {
    check_unit_receipt_records_only_adapter_reported_outputs()
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn forced_candidate_and_no_store_adapter_copy_execute_cleanly() -> io::Result<()> {
    check_forced_candidate_and_no_store_adapter_copy()
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn missing_store_without_adapter_copy_reports_store_write_failed() -> io::Result<()> {
    check_missing_store_reports_store_write_failed()
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn forced_reference_projection_failure_permits_matching_grant_without_core() -> io::Result<()> {
    check_forced_reference_projection_failure_permits_matching_grant()
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn forced_reference_projection_failure_still_checks_session_grants() -> io::Result<()> {
    check_forced_reference_projection_failure_still_checks_session_grants()
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn forced_product_rejects_reference_only_emit() -> io::Result<()> {
    check_forced_product_rejects_reference_only_emit()
}

#[cfg(windows)]
#[test]
fn windows_loads_the_verified_dll_and_repairs_only_the_store() -> io::Result<()> {
    check_windows_adapter()
}

#[cfg(windows)]
fn check_windows_adapter() -> io::Result<()> {
    let cwd = role_temp_dir("role DLL 測試")?;
    let source = cwd.join("lib.rs");
    let store = cwd.join("crabinary/store");
    fs::write(
        &source,
        b"pub fn answer() -> u32 { let unused_example = 1; 42 }",
    )?;
    for name in ["first", "repaired"] {
        let output = cwd.join(format!("lib{name}.rlib"));
        let run = role_command(&cwd, &source, &output)
            .env_remove("CRABINARY_STORE")
            .env("LOCALAPPDATA", &cwd)
            .output()?;
        assert!(run.status.success(), "{run:?}");
        assert!(output.is_file());
        let diagnostics = String::from_utf8_lossy(&run.stderr);
        assert_eq!(
            diagnostics.matches("warning: unused variable").count(),
            1,
            "{diagnostics}"
        );
        let library = first_file(&store.join("adapter"))?;
        assert_eq!(library.extension(), Some(std::ffi::OsStr::new("dll")));
        if name == "first" {
            fs::write(library, b"damaged")?;
        }
    }
    check_damaged_adapter_copy_is_not_repaired(&cwd, &source, &store)
}
