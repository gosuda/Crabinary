use std::fs;
use std::path::Path;
use std::process::Command;

use crabinary_engine::adapter::{
    AdapterResponse, CodegenPath, CompileUnitRequest, DevPolicyVersion, FallbackReason, PassMask,
};

use rustc_session::config::DebugInfo;

use super::*;
use crate::compile::compile_unit;
use crate::tests::{
    TEST_COMPILER_LOCK, TempTestDir, config_id, empty_str_list, saved_disk, str_list_view, unit_id,
};

#[test]
fn observation_rejects_redirected_stdio_and_non_regular_descriptors() -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::symlink;

    const CHILD: &str = "CRABINARY_TEST_OBSERVATION_DIR";
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = Path::new(&dir);
        for name in ["stdin", "stdout-link", "stderr-link", "device"] {
            let file = fs::File::open(dir.join(name))?;
            assert!(
                observe::open_descriptor(file.as_raw_fd()).is_err(),
                "{name}"
            );
        }
        let (_reader, writer) = std::io::pipe()?;
        assert!(observe::open_descriptor(writer.as_raw_fd()).is_err());
        let sink = fs::File::open(dir.join("sink"))?;
        observe::open_descriptor(sink.as_raw_fd())?.write_all(b"event")?;
        return Ok(());
    }

    let tmp = TempTestDir::new("observation-stdio");
    let dir = tmp.path();
    let stdin = tmp.write("stdin", "");
    let stdout = tmp.write("stdout", "");
    let stderr = tmp.write("stderr", "");
    let sink = tmp.write("sink", "prior");
    symlink(&stdout, dir.join("stdout-link"))?;
    fs::hard_link(&stderr, dir.join("stderr-link"))?;
    symlink("/dev/null", dir.join("device"))?;
    let status = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "mir_passes::tests::observation_rejects_redirected_stdio_and_non_regular_descriptors",
        ])
        .env(CHILD, dir)
        .stdin(fs::File::open(stdin)?)
        .stdout(fs::File::create(stdout)?)
        .stderr(fs::File::create(stderr)?)
        .status()?;
    assert!(status.success());
    assert_eq!(fs::read(sink)?, b"priorevent");
    Ok(())
}

#[test]
fn session_pins_enforce_opt_level_less_and_mir_opt_level_one() {
    let mut opts = Options {
        debuginfo: DebugInfo::Full,
        debug_assertions: true,
        ..Options::default()
    };
    opts.cg.debug_assertions = Some(true);
    opts.cg.overflow_checks = Some(true);
    opts.unstable_opts.ub_checks = Some(true);
    apply_dev_policy_session_pins(&mut opts, PassMask::ALL.without(PassMask::PASS_E));
    assert_eq!(opts.optimize, OptLevel::No);
    assert!(!opts.cg.no_prepopulate_passes);
    apply_dev_policy_session_pins(&mut opts, PassMask::ALL);
    assert_eq!(opts.optimize, OptLevel::Less);
    assert!(opts.cg.no_prepopulate_passes);
    assert_eq!(opts.unstable_opts.mir_opt_level, Some(1));
    assert_eq!(opts.optimize.mir_opt_level(), 2);
    assert!(opts.debug_assertions);
    assert_eq!(opts.cg.debug_assertions, Some(true));
    assert_eq!(opts.cg.overflow_checks, Some(true));
    assert_eq!(opts.unstable_opts.ub_checks, Some(true));
    assert_eq!(opts.debuginfo, DebugInfo::Full);
}

#[test]
fn active_policy_and_cycle_stack_guards_restore_state() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let policy = CodegenPath::DevPolicy {
        version: DevPolicyVersion(1),
        passes: PassMask::PASS_A.union(PassMask::PASS_E),
    };
    {
        let _g = ActiveMirPolicyGuard::enter(policy);
        assert!(DEV_POLICY_ACTIVE.load(Ordering::SeqCst));
        assert_eq!(
            ACTIVE_PASS_MASK.load(Ordering::SeqCst),
            PassMask::PASS_A.union(PassMask::PASS_E).bits()
        );
        let fake_def = DefId::local(rustc_hir::def_id::DefIndex::from_u32(999));
        let stack_guard = ActiveDefStackGuard::try_push(fake_def);
        assert!(stack_guard.is_some());
        assert!(ActiveDefStackGuard::try_push(fake_def).is_none());
        drop(stack_guard);
        assert!(ActiveDefStackGuard::try_push(fake_def).is_some());
    }
    assert!(!DEV_POLICY_ACTIVE.load(Ordering::SeqCst));
}

#[test]
fn i08_borrowck_error_fails_before_mir_passes() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("mir-i08");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let src = tmp.write(
        "src/lib.rs",
        "pub fn bad_borrow() -> u32 {\n    let mut x = 1_u32;\n    let r = &mut x;\n    let s = &x;\n    *r = 2;\n    *s\n}\n",
    );
    let mut args_buf = Vec::new();
    let args = str_list_view(
        &["--edition=2024", "--crate-type=rlib", "-Cdebuginfo=2"],
        &mut args_buf,
    );
    let resp = compile_unit(&CompileUnitRequest {
        unit_id: unit_id(10),
        config_id: config_id(1),
        snapshot: saved_disk(1),
        crate_name: "bad_i08",
        crate_root: &src.display().to_string(),
        out_dir: &out_dir.display().to_string(),
        emit_kind: "metadata",
        sysroot: None,
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion(1),
            passes: PassMask::ALL,
        },
        rustc_args: args,
        extern_rlibs: empty_str_list(),
        env_pairs: empty_str_list(),
        repack_svh: None,
        dev_queries: None,
        check_only: false,
    })
    .unwrap();
    let AdapterResponse::Compiled(c) = resp else {
        panic!("expected Compiled")
    };
    assert!(!c.success);
    assert!(c.stderr.contains("borrow"), "stderr: {}", c.stderr);
}

fn compile_passes_bin(src: &Path, out_dir: &Path, passes: PassMask) {
    let mut args_buf = Vec::new();
    let args = str_list_view(
        &["--edition=2024", "--crate-type=bin", "-Cdebuginfo=2"],
        &mut args_buf,
    );

    let resp = compile_unit(&CompileUnitRequest {
        unit_id: unit_id(11),
        config_id: config_id(1),
        snapshot: saved_disk(1),
        crate_name: "passes_bin",
        crate_root: &src.display().to_string(),
        out_dir: &out_dir.display().to_string(),
        emit_kind: "link",
        sysroot: None,
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion(1),
            passes,
        },
        rustc_args: args,
        extern_rlibs: empty_str_list(),
        env_pairs: empty_str_list(),
        repack_svh: None,
        dev_queries: None,
        check_only: false,
    })
    .unwrap();
    let AdapterResponse::Compiled(compiled) = resp else {
        panic!("expected Compiled")
    };
    assert!(compiled.success, "passes stderr: {}", compiled.stderr);
    let output = Command::new(out_dir.join("passes_bin")).output().unwrap();
    assert!(
        output.status.success(),
        "passes={passes:?} stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn passes_a_through_e_mutual_recursion_and_debug_guard_probe_compile_and_run() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("mir-passes-ae");
    let out_dir = tmp.path().join("out");
    let guard_out = tmp.path().join("guard_out");
    fs::create_dir_all(&out_dir).unwrap();
    fs::create_dir_all(&guard_out).unwrap();

    let src = tmp.write(
        "src/main.rs",
        concat!(
            "#[inline]\n",
            "fn ping(n: u32) -> u32 { if n == 0 { 0 } else { pong(n - 1) + 1 } }\n",
            "#[inline]\n",
            "fn pong(n: u32) -> u32 { if n == 0 { 0 } else { ping(n - 1) + 1 } }\n",
            "#[inline]\n",
            "#[track_caller]\n",
            "fn caller_line() -> u32 { std::panic::Location::caller().line() }\n",
            "#[inline]\n",
            "fn leaf(x: u32) -> u32 { x + 1 }\n",
            "#[inline]\n",
            "fn mid(x: u32) -> u32 { leaf(x) * 2 }\n",
            "#[inline(never)]\n",
            "fn no_inline(x: u32) -> u32 { x + 3 }\n",
            "fn scalar_and_bounds(s: &[u32]) -> u32 {\n",
            "    let mut acc = 10_u32;\n",
            "    acc = acc + 5;\n",
            "    acc = acc + no_inline(1);\n",
            "    if s.len() > 2 {\n",
            "        acc + s[0] + s[1] + s[2]\n",
            "    } else {\n",
            "        acc\n",
            "    }\n",
            "}\n",
            "fn main() {\n",
            "    let l = caller_line();\n",
            "    assert_eq!(l, 25);\n",
            "    #[inline] fn identity(x: u32) -> u32 { x }\n",
            "    assert_eq!(identity(std::hint::black_box(7)), 7);\n",
            "    assert_eq!(ping(4), 4);\n",
            "    let x = std::hint::black_box(u32::MAX); assert!(std::panic::catch_unwind(|| leaf(x)).is_err());\n",
            "    let n = std::hint::black_box(1); let a = [1, 3]; let mut i = n; assert_eq!(a[i], 3); i += 1; assert!(std::panic::catch_unwind(|| a[i]).is_err());\n",
            "    let neg = -1i8; assert!(neg < 0); let shifted = !2u8; assert_eq!(shifted, 253);\n",
            "    let mut calls = 0; debug_assert!({ calls += 1; true }); assert_eq!(calls, 1);\n",
            "    assert_eq!(mid(5), 12);\n",
            "    assert_eq!(scalar_and_bounds(&[1, 2, 3]), 25);\n",
            "}\n",
        ),
    );

    compile_passes_bin(&src, &out_dir, PassMask::ALL);
    for pass in [
        PassMask::PASS_A,
        PassMask::PASS_B,
        PassMask::PASS_C,
        PassMask::PASS_D,
        PassMask::PASS_E,
    ] {
        compile_passes_bin(&src, &guard_out, PassMask::ALL.without(pass));
    }
    REJECTED_EDIT.store(false, Ordering::SeqCst);
    FORCE_DEBUG_GUARD_FAILURE.store(true, Ordering::SeqCst);
    compile_passes_bin(&src, &guard_out, PassMask::ALL);
    FORCE_DEBUG_GUARD_FAILURE.store(false, Ordering::SeqCst);
    assert!(REJECTED_EDIT.load(Ordering::SeqCst));
}

fn observe_mir_opt_level(
    src: &Path,
    out_dir: &Path,
    codegen_path: CodegenPath,
    extra_args: &[&str],
) -> usize {
    let mut args_vec = vec!["--edition=2024", "--crate-type=rlib"];
    args_vec.extend_from_slice(extra_args);
    let mut buf = Vec::new();
    LAST_OBSERVED_MIR_OPT_LEVEL.store(usize::MAX, Ordering::SeqCst);
    let resp = compile_unit(&CompileUnitRequest {
        unit_id: unit_id(13),
        config_id: config_id(1),
        snapshot: saved_disk(1),
        crate_name: "opt_pin",
        crate_root: &src.display().to_string(),
        out_dir: &out_dir.display().to_string(),
        emit_kind: "metadata",
        sysroot: None,
        codegen_path,
        rustc_args: str_list_view(&args_vec, &mut buf),
        extern_rlibs: empty_str_list(),
        env_pairs: empty_str_list(),
        repack_svh: None,
        dev_queries: None,
        check_only: false,
    })
    .unwrap();
    let AdapterResponse::Compiled(compiled) = resp else {
        panic!("expected Compiled")
    };
    assert!(compiled.success, "opt pin stderr: {}", compiled.stderr);
    LAST_OBSERVED_MIR_OPT_LEVEL.load(Ordering::SeqCst)
}

#[test]
fn mir_opt_level_two_passes_are_absent_under_dev_policy_pin() {
    let _guard = TEST_COMPILER_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("mir-opt-pin");
    let dev_out = tmp.path().join("dev_out");
    let ref_out = tmp.path().join("ref_out");
    fs::create_dir_all(&dev_out).unwrap();
    fs::create_dir_all(&ref_out).unwrap();

    let src = tmp.write(
        "src/lib.rs",
        "pub fn sample(a: u32, b: u32) -> u32 {\n    let x = a + b;\n    let y = a + b;\n    if x == y { x } else { 0 }\n}\n",
    );

    let dev_level = observe_mir_opt_level(
        &src,
        &dev_out,
        CodegenPath::DevPolicy {
            version: DevPolicyVersion(1),
            passes: PassMask::ALL,
        },
        &["-Cdebuginfo=2"],
    );
    let ref_level = observe_mir_opt_level(
        &src,
        &ref_out,
        CodegenPath::Reference(FallbackReason::ReleaseProfile),
        &["-Copt-level=1"],
    );

    assert_eq!(dev_level, 1, "DevPolicy must pin mir_opt_level to 1");
    assert_eq!(
        ref_level, 2,
        "OptLevel::Less defaults mir_opt_level to 2 without pin"
    );
}
