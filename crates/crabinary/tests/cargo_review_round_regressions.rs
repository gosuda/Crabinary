//! Integration regressions for group-writable configured-runner rejection, private staged executable runs with `$ORIGIN` shared libraries and `noexec` `TMPDIR`, receipt HMAC authentication, untrusted non-sticky `TMPDIR` rejection, caller `CRABINARY_STORE` preservation, symlinked `--target-dir` parent resolution, two-step conditional `rustflags`, and CLI `--config` file aliases.

#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "crab-review-round-{name}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    let authority = state.join("crabinary");
    fs::create_dir_all(&authority)?;
    fs::set_permissions(&authority, fs::Permissions::from_mode(0o700))?;
    fs::create_dir_all(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700))?;
    Ok((state, store))
}

fn write_bin_project(root: &Path, name: &str, main_src: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )?;
    fs::write(pkg.join("src/main.rs"), main_src)?;
    Ok(pkg)
}

fn write_marker_wrapper(script_path: &Path, marker_path: &Path) -> io::Result<()> {
    fs::write(
        script_path,
        format!(
            "#!/bin/sh\nprintf 'ran' > '{}'\nexec \"$@\"\n",
            marker_path.display()
        ),
    )?;
    fs::set_permissions(script_path, fs::Permissions::from_mode(0o755))
}

fn run_crab(cwd: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(cwd)
        .args(args)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
}

fn assert_ok_exit(out: &Output) {
    assert!(
        out.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn make_target_group_writable(pkg: &Path, bin_name: &str) -> io::Result<()> {
    let debug_dir = pkg.join("target/debug");
    fs::set_permissions(&debug_dir, fs::Permissions::from_mode(0o775))?;
    fs::set_permissions(debug_dir.join(bin_name), fs::Permissions::from_mode(0o775))
}

fn check_group_writable_target_rejects_runner_but_stages_direct_run() -> io::Result<()> {
    let root = fixture_dir("group-writable")?;
    let pkg = write_bin_project(
        &root,
        "group_pkg",
        "fn main() { println!(\"direct-staged-ok\"); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    assert_ok_exit(&run_crab(&pkg, &state, &store, &["build", "--offline"])?);
    make_target_group_writable(&pkg, "group_pkg")?;

    let direct = run_crab(&pkg, &state, &store, &["run", "--offline"])?;
    assert_ok_exit(&direct);
    assert!(String::from_utf8_lossy(&direct.stdout).contains("direct-staged-ok"));

    let blocked = run_with_configured_runner(&root, &pkg, &state, &store)?;
    assert_eq!(blocked.0.status.code(), Some(101));
    assert!(!blocked.1.exists());
    verify_unauthenticated_receipt_tampering_fails(&pkg, &state, &store)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn run_with_configured_runner(
    root: &Path,
    pkg: &Path,
    state: &Path,
    store: &Path,
) -> io::Result<(Output, PathBuf)> {
    let marker = root.join("runner_ran.marker");
    let wrap = root.join("wrap.sh");
    write_marker_wrapper(&wrap, &marker)?;
    let cfg = format!(
        "target.{}.runner='{}'",
        platform::host::HOST_TRIPLE,
        wrap.display()
    );
    let out = run_crab(pkg, state, store, &["run", "--offline", "--config", &cfg])?;
    Ok((out, marker))
}

fn verify_unauthenticated_receipt_tampering_fails(
    pkg: &Path,
    state: &Path,
    store: &Path,
) -> io::Result<()> {
    let auth_outputs = pkg.join("target/crabinary/receipts/auth/outputs");
    for entry in fs::read_dir(&auth_outputs)? {
        let path = entry?.path();
        if path.is_file() {
            fs::write(&path, "0".repeat(64))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
    }
    let tampered = run_crab(pkg, state, store, &["run", "--offline"])?;
    assert_eq!(tampered.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("crab: ReceiptMissing:"));
    assert!(!String::from_utf8_lossy(&tampered.stdout).contains("direct-staged-ok"));
    Ok(())
}

#[test]
fn group_writable_target_dir_rejects_configured_runner_while_direct_run_executes_staged_copy()
-> io::Result<()> {
    check_group_writable_target_rejects_runner_but_stages_direct_run()
}

fn setup_two_step_alias_fixture(root: &Path, pkg: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(root.join("real_out_parent/sub"))?;
    symlink(root.join("real_out_parent/sub"), pkg.join("out_link"))?;
    let wrong_marker = root.join("wrong_runner.marker");
    let wrong_wrap = root.join("wrong_wrap.sh");
    write_marker_wrapper(&wrong_wrap, &wrong_marker)?;
    fs::write(
        pkg.join("shared.toml"),
        format!(
            "[target.{}]\nrustflags = [\"--cfg\", \"runner_gate\"]\n[target.'cfg(runner_gate)']\nrustflags = [\"-C\", \"panic=abort\"]\n[target.'cfg(all(runner_gate, panic = \"unwind\"))']\nrunner = \"{}\"\n",
            platform::host::HOST_TRIPLE,
            wrong_wrap.display()
        ),
    )?;
    symlink(pkg.join("shared.toml"), pkg.join("alias.toml"))?;
    Ok(wrong_marker)
}

fn check_symlinked_target_dir_and_config_aliases_and_two_step_flags() -> io::Result<()> {
    let root = fixture_dir("symlink-target-and-flags")?;
    let pkg = write_bin_project(
        &root,
        "flag_pkg",
        "fn main() { println!(\"flag-pkg-ok\"); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    let wrong_marker = setup_two_step_alias_fixture(&root, &pkg)?;
    let out = run_crab(
        &pkg,
        &state,
        &store,
        &[
            "run",
            "--offline",
            "--target-dir",
            "out_link/../actual_target",
            "--config",
            "shared.toml",
            "--config",
            "alias.toml",
        ],
    )?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("flag-pkg-ok"));
    assert!(!wrong_marker.exists());
    assert!(
        root.join("real_out_parent/actual_target/crabinary/receipts")
            .is_dir()
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn symlinked_target_dir_config_aliases_and_two_step_conditional_rustflags_succeed() -> io::Result<()>
{
    check_symlinked_target_dir_and_config_aliases_and_two_step_flags()
}

#[cfg(target_os = "linux")]
fn build_native_cdylib(root: &Path) -> io::Result<PathBuf> {
    let dylib_dir = root.join("native_lib");
    fs::create_dir_all(&dylib_dir)?;
    let src = dylib_dir.join("lib.rs");
    fs::write(
        &src,
        "#[unsafe(no_mangle)]\npub extern \"C\" fn crab_origin_magic() -> i32 { 77 }\n",
    )?;
    let out_so = dylib_dir.join("libcrab_origin.so");
    let rustc = platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    let status = Command::new(rustc)
        .args(["--crate-type=cdylib", "--edition=2024", "-o"])
        .arg(&out_so)
        .arg(&src)
        .status()?;
    assert!(status.success());
    Ok(out_so)
}

#[cfg(target_os = "linux")]
fn write_origin_consumer_project(root: &Path, so_path: &Path) -> io::Result<PathBuf> {
    let pkg = write_bin_project(
        root,
        "origin_app",
        concat!(
            "unsafe extern \"C\" { fn crab_origin_magic() -> i32; }\n",
            "fn main() {\n",
            "    let store = std::env::var(\"CRABINARY_STORE\").unwrap_or_default();\n",
            "    println!(\"origin={};store={store}\", unsafe { crab_origin_magic() });\n",
            "}\n",
        ),
    )?;
    let search_dir = so_path
        .parent()
        .ok_or_else(|| io::Error::other("missing dylib dir"))?;
    fs::write(
        pkg.join("build.rs"),
        format!(
            "fn main() {{\n    println!(\"cargo:rustc-link-search=native={}\");\n    println!(\"cargo:rustc-link-lib=dylib=crab_origin\");\n    println!(\"cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN\");\n}}\n",
            search_dir.display()
        ),
    )?;
    Ok(pkg)
}

#[cfg(target_os = "linux")]
fn allocate_noexec_or_fallback_tmp(root: &Path) -> io::Result<PathBuf> {
    let shm = Path::new("/dev/shm").join(format!(
        "crab-staged-noexec-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&shm);
    if fs::create_dir_all(&shm).is_ok() {
        fs::set_permissions(&shm, fs::Permissions::from_mode(0o700))?;
        return Ok(shm);
    }
    let fallback = root.join("fallback_tmp");
    fs::create_dir_all(&fallback)?;
    fs::set_permissions(&fallback, fs::Permissions::from_mode(0o700))?;
    Ok(fallback)
}

#[cfg(target_os = "linux")]
fn prepare_staged_origin_fixture(root: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let so_path = build_native_cdylib(root)?;
    let pkg = write_origin_consumer_project(root, &so_path)?;
    let (state, store) = create_state_and_store(root)?;
    assert_ok_exit(&run_crab(&pkg, &state, &store, &["build", "--offline"])?);
    fs::copy(&so_path, pkg.join("target/debug/libcrab_origin.so"))?;
    fs::set_permissions(
        pkg.join("target/debug/origin_app"),
        fs::Permissions::from_mode(0o775),
    )?;
    Ok((pkg, state, store))
}

#[cfg(target_os = "linux")]
fn assert_untrusted_tmp_ignored(
    root: &Path,
    pkg: &Path,
    state: &Path,
    store: &Path,
) -> io::Result<()> {
    let untrusted_tmp = root.join("untrusted_world_tmp");
    fs::create_dir_all(&untrusted_tmp)?;
    fs::set_permissions(&untrusted_tmp, fs::Permissions::from_mode(0o777))?;
    assert_staged_origin_run(pkg, state, store, &untrusted_tmp)?;
    assert_eq!(fs::read_dir(&untrusted_tmp)?.count(), 0);
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_staged_origin_noexec_untrusted_tmp_and_store_override() -> io::Result<()> {
    let root = fixture_dir("origin-noexec-store")?;
    let (pkg, state, store) = prepare_staged_origin_fixture(&root)?;
    let noexec_tmp = allocate_noexec_or_fallback_tmp(&root)?;
    assert_staged_origin_run(&pkg, &state, &store, &noexec_tmp)?;
    assert_untrusted_tmp_ignored(&root, &pkg, &state, &store)?;
    let _ = fs::remove_dir_all(&noexec_tmp);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[cfg(target_os = "linux")]
fn assert_staged_origin_run(
    pkg: &Path,
    state: &Path,
    store: &Path,
    tmpdir: &Path,
) -> io::Result<()> {
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(pkg)
        .args(["run", "--offline"])
        .env("TMPDIR", tmpdir)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    let expected = format!("origin=77;store={}", store.display());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&expected), "stdout={stdout}");
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn staged_direct_run_preserves_origin_shared_libs_under_noexec_or_untrusted_tmpdir_and_store_env()
-> io::Result<()> {
    check_staged_origin_noexec_untrusted_tmp_and_store_override()
}
