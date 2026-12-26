//! End-to-end `ProductCode` DWARF `.debug_line` equivalence tests (D19).
#![cfg(target_os = "linux")]

use std::collections::BTreeSet;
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

const PROBE_SOURCE: &[u8] = concat!(
    "#[inline(never)]\n",
    "pub fn check_frames() -> i32 {\n",
    "    let text = std::backtrace::Backtrace::force_capture().to_string();\n",
    "    if text.contains(\"sample_bt.rs:5\") { 37 } else { 1 }\n",
    "}\n",
)
.as_bytes();

const BACKTRACE_SOURCE: &[u8] = concat!(
    "#![no_main]\n",
    "extern crate bt_probe;\n",
    "#[inline(never)]\n",
    "fn capture_leaf(seed: i32) -> i32 {\n",
    "    let base = bt_probe::check_frames();\n",
    "    base.wrapping_add(seed)\n",
    "}\n",
    "#[unsafe(no_mangle)]\n",
    "pub extern \"C\" fn main() -> i32 {\n",
    "    capture_leaf(5)\n",
    "}\n",
)
.as_bytes();

struct TestEnv {
    root: PathBuf,
    outside_dir: PathBuf,
    store: PathBuf,
    probe_rlib: PathBuf,
}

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

fn build_probe_rlib(root: &Path, store: &Path) -> io::Result<PathBuf> {
    let probe_src = root.join("bt_probe.rs");
    let probe_rlib = root.join("libbt_probe.rlib");
    fs::write(&probe_src, PROBE_SOURCE)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.current_dir(root)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", store);
    for variable in CONTROL_VARIABLES {
        cmd.env_remove(variable);
    }
    cmd.args([
        "--crate-name",
        "bt_probe",
        "--crate-type",
        "rlib",
        "--edition",
        "2024",
        "-C",
        "panic=abort",
        "-C",
        "embed-bitcode=no",
    ])
    .arg("-o")
    .arg(&probe_rlib)
    .arg(&probe_src);
    let output = run_with_input(&mut cmd, None)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    Ok(probe_rlib)
}

fn compile_lane(
    env: &TestEnv,
    subdir: &str,
    lane: &str,
    debuginfo: &str,
    candidate: &[u8],
) -> io::Result<(PathBuf, PathBuf, Vec<PathBuf>)> {
    let work_dir = env.root.join(subdir);
    let src_dir = work_dir.join("src");
    fs::create_dir_all(&src_dir)?;
    fs::write(src_dir.join("sample_bt.rs"), BACKTRACE_SOURCE)?;
    let bin = work_dir.join("app");
    let extern_arg = format!("bt_probe={}", env.probe_rlib.display());
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.current_dir(&work_dir)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", &env.store);
    for variable in CONTROL_VARIABLES {
        cmd.env_remove(variable);
    }
    cmd.args([
        "--crate-name",
        "app",
        "--crate-type",
        "bin",
        "--edition",
        "2024",
        "-C",
        "panic=abort",
        "-C",
        debuginfo,
        "--extern",
        &extern_arg,
    ])
    .arg("-o")
    .arg(&bin)
    .arg("src/sample_bt.rs")
    .env("CRABINARY_FORCE_LANE", lane)
    .env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_with_input(&mut cmd, Some(candidate))?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let objs = collect_object_files(&work_dir)?;
    assert_ne!(objs, [] as [PathBuf; 0]);
    Ok((work_dir, bin, objs))
}

fn collect_object_files(work_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut objs = Vec::new();
    for entry in fs::read_dir(work_dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "o") {
            objs.push(path);
        }
    }
    objs.sort();
    Ok(objs)
}

fn has_debug_section(path: &Path) -> io::Result<bool> {
    let output = Command::new("readelf").args(["-SW"]).arg(path).output()?;
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.contains(" .debug_line ") || text.contains(" .debug_info "))
}

fn decoded_source_lines(
    cwd: &Path,
    objects: &[PathBuf],
    file_name: &str,
) -> io::Result<BTreeSet<u32>> {
    let mut lines = BTreeSet::new();
    for obj in objects {
        let output = Command::new("readelf")
            .current_dir(cwd)
            .arg("--debug-dump=decodedline")
            .arg(obj)
            .output()?;
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        collect_decoded_lines(&text, file_name, &mut lines);
    }
    Ok(lines)
}

fn collect_decoded_lines(text: &str, file_name: &str, out: &mut BTreeSet<u32>) {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if !first.ends_with(file_name) {
            continue;
        }
        if let Some(num) = parts.next().and_then(|tok| tok.parse::<u32>().ok())
            && num > 0
        {
            out.insert(num);
        }
    }
}

fn symbol_address(bin: &Path, name: &str) -> io::Result<String> {
    let output = Command::new("nm").arg("-n").arg(bin).output()?;
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 3 && parts[2] == name {
            return Ok(format!("0x{}", parts[0]));
        }
    }
    Err(io::Error::other(format!("symbol {name} not found")))
}

fn verify_out_of_dir_resolution(
    outside_dir: &Path,
    work_dir: &Path,
    prod_bin: &Path,
    prod_objs: &[PathBuf],
) -> io::Result<()> {
    let canonical_work = fs::canonicalize(work_dir)?;
    let work_str = canonical_work.to_string_lossy();
    let mut found_comp_dir = false;
    for obj in prod_objs {
        let info = Command::new("readelf")
            .current_dir(outside_dir)
            .arg("--debug-dump=info")
            .arg(obj)
            .output()?;
        assert!(info.status.success());
        let text = String::from_utf8_lossy(&info.stdout);
        if text.contains("DW_AT_comp_dir") && text.contains(work_str.as_ref()) {
            found_comp_dir = true;
        }
    }
    assert!(found_comp_dir, "missing DW_AT_comp_dir={work_str}");
    let main_addr = symbol_address(prod_bin, "main")?;
    let resolved = Command::new("addr2line")
        .current_dir(outside_dir)
        .arg("-e")
        .arg(prod_bin)
        .arg(&main_addr)
        .output()?;
    assert!(resolved.status.success());
    let line_text = String::from_utf8_lossy(&resolved.stdout);
    let expected_src = canonical_work.join("src/sample_bt.rs");
    let expected_prefix = format!("{}:10", expected_src.display());
    assert!(
        line_text.trim().ends_with(&expected_prefix),
        "got {line_text:?}, expected {expected_prefix:?}"
    );
    Ok(())
}

fn verify_level_zero(env: &TestEnv) -> io::Result<()> {
    let (_, prod0_bin, prod0_objs) = compile_lane(
        env,
        "prod0",
        "ProductCode",
        "debuginfo=0",
        CORE_CANDIDATE.as_bytes(),
    )?;
    for obj in &prod0_objs {
        assert!(!has_debug_section(obj)?, "{}", obj.display());
    }
    let status = Command::new(&prod0_bin)
        .current_dir(&env.outside_dir)
        .status()?;
    assert_eq!(status.code(), Some(6));
    Ok(())
}

fn verify_positive_level(env: &TestEnv, level: &str) -> io::Result<()> {
    let (prod_dir, prod_bin, prod_objs) = compile_lane(
        env,
        &format!("prod-{level}"),
        "ProductCode",
        level,
        CORE_CANDIDATE.as_bytes(),
    )?;
    let (_, _, ref_objs) = compile_lane(
        env,
        &format!("ref-{level}"),
        "ReferenceCode",
        level,
        REFERENCE_CORE_CANDIDATE.as_bytes(),
    )?;
    let prod_lines = decoded_source_lines(&env.outside_dir, &prod_objs, "sample_bt.rs")?;
    let bin_lines = decoded_source_lines(
        &env.outside_dir,
        std::slice::from_ref(&prod_bin),
        "sample_bt.rs",
    )?;
    let ref_lines = decoded_source_lines(&env.outside_dir, &ref_objs, "sample_bt.rs")?;
    for expected_line in [5_u32, 7, 10] {
        assert!(ref_lines.contains(&expected_line), "{ref_lines:?}");
        assert!(prod_lines.contains(&expected_line), "{prod_lines:?}");
        assert!(bin_lines.contains(&expected_line), "{bin_lines:?}");
    }
    verify_out_of_dir_resolution(&env.outside_dir, &prod_dir, &prod_bin, &prod_objs)?;
    let status = Command::new(&prod_bin)
        .current_dir(&env.outside_dir)
        .status()?;
    assert_eq!(status.code(), Some(42));
    Ok(())
}

fn check_debug_lines_match_reference_and_resolve_backtraces() -> io::Result<()> {
    let root = temp_dir("product-debug-lines")?;
    let outside_dir = root.join("outside");
    fs::create_dir_all(&outside_dir)?;
    let store = root.join("store");
    let probe_rlib = build_probe_rlib(&root, &store)?;
    let env = TestEnv {
        root,
        outside_dir,
        store,
        probe_rlib,
    };
    verify_level_zero(&env)?;
    verify_positive_level(&env, "debuginfo=1")?;
    verify_positive_level(&env, "debuginfo=2")
}

#[test]
fn debug_lines_match_reference_and_resolve_backtraces() -> io::Result<()> {
    check_debug_lines_match_reference_and_resolve_backtraces()
}
