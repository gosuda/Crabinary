//! Integration regressions for stale direct inode fallback, store key switches, partitioned `--no-store` copied-output lookups, shared store and `target/crabinary` permission preservation, relative workspace stores, error-receipt recovery, `--message-format <FMT>`, nested staged resources, executable sibling helpers, and group-writable neighbor library rejection.

#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "cargo-auth-staging-{name}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
    Ok(dir)
}

fn create_state_and_store(root: &Path, store_name: &str) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let authority = state.join("crabinary");
    fs::create_dir_all(&authority)?;
    fs::set_permissions(&authority, fs::Permissions::from_mode(0o700))?;
    let store = root.join(store_name);
    fs::create_dir_all(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700))?;
    Ok((state, store))
}

fn run_crab(cwd: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(cwd)
        .args(args)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

fn assert_ok_exit(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write_two_lib_targets_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("dual");
    fs::create_dir_all(pkg.join("src/bin"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"dual\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(
        pkg.join("src/lib.rs"),
        "#[must_use]\npub fn val() -> i32 { 7 }\n",
    )?;
    fs::write(
        pkg.join("src/bin/other.rs"),
        "fn main() { println!(\"{}\", dual::val()); }\n",
    )?;
    Ok(pkg)
}

fn write_fake_cargo_reporting(
    script: &Path,
    pkg_dir: &Path,
    target_name: &str,
    artifact_file: &Path,
) -> io::Result<()> {
    let pkg_canon = pkg_dir.canonicalize()?;
    let manifest = pkg_dir.join("Cargo.toml").canonicalize()?;
    let line = format!(
        "{{\"reason\":\"compiler-artifact\",\"package_id\":\"path+file://{}#0.1.0\",\"manifest_path\":\"{}\",\"target\":{{\"name\":\"{target_name}\"}},\"profile\":{{\"opt_level\":\"0\",\"debuginfo\":2,\"test\":false}},\"filenames\":[\"{}\"],\"fresh\":true}}",
        pkg_canon.display(),
        manifest.display(),
        artifact_file.display()
    );
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' '{line}'\nprintf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'\n"
    );
    fs::write(script, body)?;
    fs::set_permissions(script, fs::Permissions::from_mode(0o755))
}

fn verify_stale_direct_inode_falls_back_to_copy(
    root: &Path,
    pkg: &Path,
    state: &Path,
    store_a: &Path,
) -> io::Result<()> {
    let rlib_bytes = fs::read(pkg.join("target/debug/libdual.rlib"))?;
    let recycled_inode_path = pkg.join("target/debug/other");
    assert!(recycled_inode_path.is_file());
    fs::write(&recycled_inode_path, &rlib_bytes)?;
    let fake_cargo = root.join("fake_cargo_recycled.sh");
    write_fake_cargo_reporting(&fake_cargo, pkg, "dual", &recycled_inode_path)?;
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(pkg)
        .args(["build", "--offline", "--lib"])
        .env("CARGO", &fake_cargo)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store_a)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    Ok(())
}

fn verify_no_store_copied_output_ignores_old_store_entries(
    root: &Path,
    pkg: &Path,
    state: &Path,
    store_b: &Path,
) -> io::Result<()> {
    let build_dir = root.join("separate_build_dir");
    fs::create_dir_all(&build_dir)?;
    let ns_out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(pkg)
        .args(["build", "--offline", "--lib", "--no-store"])
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store_b)
        .env("CARGO_BUILD_BUILD_DIR", &build_dir)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&ns_out);
    Ok(())
}

fn verify_store_round_trip(
    root: &Path,
    pkg: &Path,
    state: &Path,
    store_a: &Path,
) -> io::Result<PathBuf> {
    let store_b = root.join("store-b");
    fs::create_dir_all(&store_b)?;
    fs::set_permissions(&store_b, fs::Permissions::from_mode(0o700))?;
    assert_ok_exit(&run_crab(
        pkg,
        state,
        &store_b,
        &["build", "--offline", "--lib"],
    )?);
    assert_ok_exit(&run_crab(
        pkg,
        state,
        store_a,
        &["build", "--offline", "--lib"],
    )?);
    Ok(store_b)
}

fn check_stale_inode_store_switch_and_no_store_copy() -> io::Result<()> {
    let root = fixture_dir("inode-and-keys")?;
    let pkg = write_two_lib_targets_project(&root)?;
    let (state, store_a) = create_state_and_store(&root, "store-a")?;
    assert_ok_exit(&run_crab(&pkg, &state, &store_a, &["build", "--offline"])?);
    verify_stale_direct_inode_falls_back_to_copy(&root, &pkg, &state, &store_a)?;
    let store_b = verify_store_round_trip(&root, &pkg, &state, &store_a)?;
    verify_no_store_copied_output_ignores_old_store_entries(&root, &pkg, &state, &store_b)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn stale_direct_inode_fallback_store_switches_and_no_store_copied_outputs_succeed() -> io::Result<()>
{
    check_stale_inode_store_switch_and_no_store_copy()
}

fn write_virtual_workspace_member(root: &Path) -> io::Result<PathBuf> {
    let ws = root.join("ws");
    fs::create_dir_all(ws.join("app/src"))?;
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"app\"]\n",
    )?;
    fs::write(
        ws.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        ws.join("app/src/lib.rs"),
        "#[must_use]\npub fn ok() -> bool { true }\n",
    )?;
    Ok(ws)
}

fn verify_error_receipt_does_not_block_recovery(root: &Path, state: &Path) -> io::Result<()> {
    let ws = write_virtual_workspace_member(&root.join("err-recovery"))?;
    let bad_store_file = root.join("store_is_file");
    fs::write(&bad_store_file, b"not-a-dir")?;
    let failed = run_crab(&ws, state, &bad_store_file, &["check", "--offline"])?;
    assert_eq!(failed.status.code(), Some(101));
    let receipts_dir = ws.join("target/crabinary/receipts");
    let json_count = fs::read_dir(&receipts_dir)?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .count();
    assert_eq!(json_count, 1);

    let good_store = root.join("recovered-store");
    fs::create_dir_all(&good_store)?;
    fs::set_permissions(&good_store, fs::Permissions::from_mode(0o700))?;
    assert_ok_exit(&run_crab(&ws, state, &good_store, &["check", "--offline"])?);
    Ok(())
}

fn verify_no_store_preserves_0755_target_crabinary(ws: &Path, state: &Path) -> io::Result<()> {
    let crab_dir = ws.join("target/crabinary");
    let receipts_dir = crab_dir.join("receipts");
    fs::set_permissions(&crab_dir, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&receipts_dir, fs::Permissions::from_mode(0o755))?;
    assert_ok_exit(&run_crab(
        ws,
        state,
        Path::new("./shared-cache"),
        &["check", "--offline", "--no-store"],
    )?);
    assert_eq!(crab_dir.metadata()?.permissions().mode() & 0o777, 0o755);
    assert_eq!(receipts_dir.metadata()?.permissions().mode() & 0o777, 0o755);
    Ok(())
}

fn check_shared_modes_relative_store_and_error_recovery() -> io::Result<()> {
    let root = fixture_dir("modes-and-rel-store")?;
    let ws = write_virtual_workspace_member(&root)?;
    let (state, _) = create_state_and_store(&root, "unused")?;
    let shared_rel = ws.join("shared-cache");
    fs::create_dir_all(&shared_rel)?;
    fs::set_permissions(&shared_rel, fs::Permissions::from_mode(0o770))?;
    assert_ok_exit(&run_crab(
        &ws,
        &state,
        Path::new("./shared-cache"),
        &["build", "--offline"],
    )?);
    assert_eq!(shared_rel.metadata()?.permissions().mode() & 0o777, 0o770);
    verify_no_store_preserves_0755_target_crabinary(&ws, &state)?;
    verify_error_receipt_does_not_block_recovery(&root, &state)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn shared_store_and_receipt_modes_relative_workspace_store_and_error_receipt_recovery()
-> io::Result<()> {
    check_shared_modes_relative_store_and_error_recovery()
}

fn write_staged_resource_and_helper_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("stage_app");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"stage_app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        concat!(
            "fn main() {\n",
            "    let exe = std::env::current_exe().unwrap();\n",
            "    let dir = exe.parent().unwrap();\n",
            "    let asset = std::fs::read_to_string(dir.join(\"assets/nested/data.txt\")).unwrap();\n",
            "    let helper = std::process::Command::new(dir.join(\"helper.sh\")).output().unwrap();\n",
            "    assert!(helper.status.success());\n",
            "    assert!(!dir.join(\"libuntrusted.so\").exists());\n",
            "    println!(\"asset={};helper={}\", asset.trim(), String::from_utf8_lossy(&helper.stdout).trim());\n",
            "}\n",
        ),
    )?;
    Ok(pkg)
}

fn plant_staged_neighbors_and_group_writable_mode(debug_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(debug_dir.join("assets/nested"))?;
    fs::write(debug_dir.join("assets/nested/data.txt"), b"nested-ok\n")?;
    fs::set_permissions(
        debug_dir.join("assets/nested/data.txt"),
        fs::Permissions::from_mode(0o644),
    )?;
    let helper = debug_dir.join("helper.sh");
    fs::write(&helper, "#!/bin/sh\nprintf 'exec-ok\\n'\n")?;
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755))?;
    let evil = debug_dir.join("libuntrusted.so");
    fs::write(&evil, b"group-writable")?;
    fs::set_permissions(&evil, fs::Permissions::from_mode(0o775))?;
    fs::set_permissions(debug_dir, fs::Permissions::from_mode(0o775))?;
    fs::set_permissions(
        debug_dir.join("stage_app"),
        fs::Permissions::from_mode(0o775),
    )
}

fn check_staged_run_assets_helpers_and_neighbor_auth() -> io::Result<()> {
    let root = fixture_dir("staged-assets-helpers")?;
    let pkg = write_staged_resource_and_helper_project(&root)?;
    let (state, store) = create_state_and_store(&root, "store")?;
    assert_ok_exit(&run_crab(
        &pkg,
        &state,
        &store,
        &["build", "--offline", "--message-format", "short"],
    )?);
    plant_staged_neighbors_and_group_writable_mode(&pkg.join("target/debug"))?;

    let out = run_crab(
        &pkg,
        &state,
        &store,
        &["run", "--offline", "--message-format", "short"],
    )?;
    assert_ok_exit(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("asset=nested-ok;helper=exec-ok"),
        "{stdout}"
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn staged_run_preserves_nested_assets_executable_helpers_and_rejects_group_writable_libs()
-> io::Result<()> {
    check_staged_run_assets_helpers_and_neighbor_auth()
}
