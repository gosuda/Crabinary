//! End-to-end Linux `x86-64` `ProductCode` stack unwinding tests (D18).
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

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

const UNWIND_PRODUCT_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.core\",\"generate.unwind\"],",
    "\"capability\":\"generate.unwind\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ProductCode\"}\n",
);

const UNWIND_REFERENCE_CANDIDATE: &str = concat!(
    "{\"capabilities\":[\"generate.core\",\"generate.unwind\"],",
    "\"capability\":\"generate.unwind\",",
    "\"front\":\"ReferenceFront\",",
    "\"lane\":\"ReferenceCode\"}\n",
);

const HELPER_LIB_SOURCE: &[u8] = concat!(
    "#[inline(never)]\n",
    "pub fn trigger_panic(code: u32) -> u32 {\n",
    "    if code == 0 {\n",
    "        panic!(\"boom-zero\");\n",
    "    }\n",
    "    code + 10\n",
    "}\n",
    "\n",
    "#[inline(never)]\n",
    "pub fn passthrough_frame(code: u32) -> u32 {\n",
    "    trigger_panic(code).wrapping_mul(2)\n",
    "}\n",
)
.as_bytes();

const APP_SOURCE: &[u8] = concat!(
    "#![no_main]\n",
    "extern crate unwind_helper;\n",
    "use std::panic::{AssertUnwindSafe, catch_unwind};\n",
    "\n",
    "static mut DROP_LOG: u32 = 0;\n",
    "\n",
    "fn reset_log() {\n",
    "    unsafe { DROP_LOG = 0; }\n",
    "}\n",
    "\n",
    "fn read_log() -> u32 {\n",
    "    unsafe { DROP_LOG }\n",
    "}\n",
    "\n",
    "struct StepGuard(u32);\n",
    "\n",
    "impl Drop for StepGuard {\n",
    "    #[inline(never)]\n",
    "    fn drop(&mut self) {\n",
    "        unsafe { DROP_LOG = DROP_LOG * 10 + self.0; }\n",
    "    }\n",
    "}\n",
    "\n",
    "#[inline(never)]\n",
    "fn direct_with_guards(code: u32) -> u32 {\n",
    "    let _first = StepGuard(1);\n",
    "    let _second = StepGuard(2);\n",
    "    let val = unwind_helper::passthrough_frame(code);\n",
    "    let _third = StepGuard(3);\n",
    "    val\n",
    "}\n",
    "\n",
    "#[inline(never)]\n",
    "fn indirect_fn_ptr(callee: fn(u32) -> u32, arg: u32) -> u32 {\n",
    "    let _outer = StepGuard(4);\n",
    "    callee(arg)\n",
    "}\n",
    "\n",
    "#[inline(never)]\n",
    "fn indirect_dyn(callee: &dyn Fn(u32) -> u32, arg: u32) -> u32 {\n",
    "    let _dyn_guard = StepGuard(5);\n",
    "    callee(arg)\n",
    "}\n",
    "\n",
    "#[unsafe(no_mangle)]\n",
    "pub extern \"C\" fn cannot_unwind_boundary(code: u32) -> u32 {\n",
    "    unwind_helper::passthrough_frame(code)\n",
    "}\n",
    "\n",
    "#[unsafe(no_mangle)]\n",
    "pub extern \"C\" fn main(argc: i32, _argv: *const *const u8) -> i32 {\n",
    "    if argc > 1 {\n",
    "        let _ = cannot_unwind_boundary(0);\n",
    "        return 0;\n",
    "    }\n",
    "    reset_log();\n",
    "    let ok = match catch_unwind(|| direct_with_guards(5)) {\n",
    "        Ok(val) => val,\n",
    "        Err(payload) => { core::mem::forget(payload); return 10; }\n",
    "    };\n",
    "    if ok != 30 || read_log() != 321 { return 11; }\n",
    "\n",
    "    reset_log();\n",
    "    match catch_unwind(|| direct_with_guards(0)) {\n",
    "        Ok(_) => return 12,\n",
    "        Err(payload) => core::mem::forget(payload),\n",
    "    }\n",
    "    if read_log() != 21 { return 13; }\n",
    "\n",
    "    reset_log();\n",
    "    let ptr: fn(u32) -> u32 = direct_with_guards;\n",
    "    match catch_unwind(|| indirect_fn_ptr(ptr, 0)) {\n",
    "        Ok(_) => return 14,\n",
    "        Err(payload) => core::mem::forget(payload),\n",
    "    }\n",
    "    if read_log() != 214 { return 15; }\n",
    "\n",
    "    reset_log();\n",
    "    let closure = |x: u32| direct_with_guards(x);\n",
    "    match catch_unwind(AssertUnwindSafe(|| indirect_dyn(&closure, 0))) {\n",
    "        Ok(_) => return 16,\n",
    "        Err(payload) => core::mem::forget(payload),\n",
    "    }\n",
    "    if read_log() != 215 { return 17; }\n",
    "    println!(\"unwind-ok\");\n",
    "    0\n",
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

fn compile_unit(
    work_dir: &Path,
    store: &Path,
    lane: &str,
    candidate: &[u8],
    args: &[&str],
) -> io::Result<()> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.current_dir(work_dir)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", store);
    for variable in CONTROL_VARIABLES {
        cmd.env_remove(variable);
    }
    cmd.args(args)
        .env("CRABINARY_FORCE_LANE", lane)
        .env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_with_input(&mut cmd, Some(candidate))?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    Ok(())
}

fn build_lane_app(root: &Path, subdir: &str, lane: &str, candidate: &[u8]) -> io::Result<PathBuf> {
    let work_dir = root.join(subdir);
    let store = work_dir.join("store");
    fs::create_dir_all(&work_dir)?;
    fs::write(work_dir.join("helper.rs"), HELPER_LIB_SOURCE)?;
    fs::write(work_dir.join("main.rs"), APP_SOURCE)?;
    compile_unit(
        &work_dir,
        &store,
        lane,
        candidate,
        &[
            "--crate-name",
            "unwind_helper",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
            "-C",
            "panic=unwind",
            "-C",
            "debuginfo=1",
            "-C",
            "embed-bitcode=no",
            "-o",
            "libunwind_helper.rlib",
            "helper.rs",
        ],
    )?;
    compile_unit(
        &work_dir,
        &store,
        lane,
        candidate,
        &[
            "--crate-name",
            "unwind_app",
            "--crate-type",
            "bin",
            "--edition",
            "2024",
            "-C",
            "panic=unwind",
            "-C",
            "debuginfo=1",
            "-C",
            "debug-assertions=no",
            "--extern",
            "unwind_helper=libunwind_helper.rlib",
            "-o",
            "unwind_app",
            "main.rs",
        ],
    )?;
    Ok(work_dir.join("unwind_app"))
}

fn check_product_unwind_matches_reference_recovery_drops_and_abort() -> io::Result<()> {
    let root = temp_dir("product-unwind-e2e")?;
    let prod_bin = build_lane_app(
        &root,
        "product",
        "ProductCode",
        UNWIND_PRODUCT_CANDIDATE.as_bytes(),
    )?;
    let ref_bin = build_lane_app(
        &root,
        "reference",
        "ReferenceCode",
        UNWIND_REFERENCE_CANDIDATE.as_bytes(),
    )?;

    let prod_ok = Command::new(&prod_bin).output()?;
    let ref_ok = Command::new(&ref_bin).output()?;
    assert_eq!(prod_ok.status.code(), Some(0), "{prod_ok:?}");
    assert_eq!(prod_ok.stdout, b"unwind-ok\n");
    assert_eq!(prod_ok.stdout, ref_ok.stdout);

    let prod_term = Command::new(&prod_bin).arg("terminate").output()?;
    let ref_term = Command::new(&ref_bin).arg("terminate").output()?;
    assert!(!prod_term.status.success(), "{prod_term:?}");
    assert!(!ref_term.status.success(), "{ref_term:?}");
    let prod_err = String::from_utf8_lossy(&prod_term.stderr);
    assert!(
        prod_err.contains("cannot unwind"),
        "expected panic_cannot_unwind message, got: {prod_err}"
    );
    Ok(())
}

#[test]
fn product_unwind_matches_reference_recovery_drops_and_abort() -> io::Result<()> {
    check_product_unwind_matches_reference_recovery_drops_and_abort()
}
