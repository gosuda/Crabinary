//! Integration regressions for conditional `cfg(...)` runners with `RUSTFLAGS`, symlinked `--config <file>` relative runner and `build.rustdoc` paths, empty runner arguments, `[env] PATH` and `argv[0]` path preservation, `noexec` `TMPDIR` string runners, untrusted target-directory rejection, and compiling `--print` flags.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "runner-cfg-hardening-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

fn assert_ok_exit(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn write_bin_project(root: &Path, name: &str, main_body: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
        ),
    )?;
    fs::write(pkg.join("src/main.rs"), main_body)?;
    Ok(pkg)
}

fn write_wrapper_script(path: &Path, body: &str) -> io::Result<()> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn pinned_or_path_rustdoc() -> PathBuf {
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustdoc");
    if pinned.is_file() {
        pinned
    } else {
        PathBuf::from("rustdoc")
    }
}

fn write_cfg_and_doc_wrappers(ws: &Path, runner_log: &Path, rustdoc_log: &Path) -> io::Result<()> {
    write_wrapper_script(
        &ws.join("tools/run_wrap.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cfg-runner' > '{}'\nexport CFG_WRAP_OK=1\nexec \"$@\"\n",
            runner_log.display()
        ),
    )?;
    let real_doc = pinned_or_path_rustdoc();
    write_wrapper_script(
        &ws.join("tools/doc_wrap.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cfg-rustdoc' > '{}'\nexec '{}' \"$@\"\n",
            rustdoc_log.display(),
            real_doc.display()
        ),
    )
}

fn setup_parent_cfg_and_rustdoc_workspace(root: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let ws = root.join("workspace_parent");
    fs::create_dir_all(ws.join(".cargo"))?;
    fs::create_dir_all(ws.join("tools"))?;
    let runner_log = root.join("cfg_runner.log");
    let rustdoc_log = root.join("cfg_rustdoc.log");
    write_cfg_and_doc_wrappers(&ws, &runner_log, &rustdoc_log)?;
    fs::write(
        ws.join(".cargo/config.toml"),
        "[target.'cfg(all(unix, crab_runner_flag_gate))']\nrunner = \"tools/run_wrap.sh\"\n\n[build]\nrustdoc = \"./tools/doc_wrap.sh\"\n",
    )?;
    let sub = write_bin_project(
        &ws,
        "sub_app",
        "fn main() { assert_eq!(std::env::var(\"CFG_WRAP_OK\").as_deref(), Ok(\"1\")); }\n",
    )?;
    fs::write(
        sub.join("src/lib.rs"),
        "/// ```\n/// assert_eq!(std::env::var(\"CFG_WRAP_OK\").as_deref(), Ok(\"1\"));\n/// ```\npub fn check() {}\n",
    )?;
    Ok((sub, runner_log, rustdoc_log))
}

fn run_crab_with_env(
    cwd: &Path,
    state: &Path,
    store: &Path,
    args: &[&str],
    rustflags: Option<&str>,
) -> io::Result<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.args(args)
        .current_dir(cwd)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("RUSTDOC")
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR");
    if let Some(flags) = rustflags {
        cmd.env("RUSTFLAGS", flags);
    }
    cmd.output()
}

fn check_cfg_relative_runner_and_configured_rustdoc() -> io::Result<()> {
    let root = fixture_dir("cfg-rel-rustdoc")?;
    let (sub, runner_log, rustdoc_log) = setup_parent_cfg_and_rustdoc_workspace(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let flags = Some("--cfg crab_runner_flag_gate");
    let run_out = run_crab_with_env(&sub, &state, &store, &["run", "--offline"], flags)?;
    assert_ok_exit(&run_out);
    assert_eq!(fs::read_to_string(&runner_log)?, "cfg-runner");
    fs::remove_file(&runner_log)?;
    let doc_out = run_crab_with_env(&sub, &state, &store, &["test", "--doc", "--offline"], flags)?;
    assert_ok_exit(&doc_out);
    assert_eq!(fs::read_to_string(&rustdoc_log)?, "cfg-rustdoc");
    assert_eq!(fs::read_to_string(&runner_log)?, "cfg-runner");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn conditional_cfg_relative_runner_and_configured_build_rustdoc_execute_through_capture()
-> io::Result<()> {
    check_cfg_relative_runner_and_configured_rustdoc()
}

fn allocate_prefer_noexec_tmpdir(fallback_root: &Path) -> io::Result<PathBuf> {
    let shm_candidate = Path::new("/dev/shm").join(format!(
        "crab-noexec-tmp-{}-Temp With Spaces",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&shm_candidate);
    if fs::create_dir_all(&shm_candidate).is_ok() {
        return Ok(shm_candidate);
    }
    let local = fallback_root.join("Temp With Spaces");
    fs::create_dir_all(&local)?;
    Ok(local)
}

fn setup_spaced_crab_and_tmpdir(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let space_bin_dir = root.join("Crab Tools").join("bin directory");
    let space_tmp = allocate_prefer_noexec_tmpdir(root)?;
    fs::create_dir_all(&space_bin_dir)?;
    for seq in 0..8 {
        let _ =
            fs::create_dir_all(space_tmp.join(format!("crab-cap-{}-{seq}", std::process::id())));
    }
    let spaced_crab = space_bin_dir.join("crab");
    fs::copy(env!("CARGO_BIN_EXE_crab"), &spaced_crab)?;
    fs::set_permissions(&spaced_crab, fs::Permissions::from_mode(0o755))?;
    Ok((spaced_crab, space_tmp))
}

fn write_forced_path_string_runner_config(pkg: &Path, custom_bin: &Path) -> io::Result<()> {
    let current_path = std::env::var("PATH").unwrap_or_default();
    let forced_path = format!("{}:{current_path}", custom_bin.display());
    fs::create_dir_all(pkg.join(".cargo"))?;
    fs::write(
        pkg.join(".cargo/config.toml"),
        format!(
            "[env]\nPATH = {{ value = '{}', force = true }}\n\n[target.{}]\nrunner = \"/usr/bin/env\"\n",
            forced_path,
            platform::host::HOST_TRIPLE
        ),
    )
}

fn check_space_in_crab_path_with_string_runner_and_planted_tmpdir() -> io::Result<()> {
    let root = fixture_dir("space-crab-path")?;
    let (spaced_crab, space_tmp) = setup_spaced_crab_and_tmpdir(&root)?;
    let custom_bin = root.join("forced_env_bin");
    fs::create_dir_all(&custom_bin)?;
    let pkg = write_bin_project(
        &root,
        "spaced_crab_pkg",
        "fn main() {\n    let path = std::env::var(\"PATH\").unwrap();\n    assert!(path.contains(\"forced_env_bin\"), \"PATH={path}\");\n    let arg0 = std::path::PathBuf::from(std::env::args_os().next().unwrap());\n    assert!(!arg0.to_string_lossy().starts_with(\"/proc/\"), \"arg0={arg0:?}\");\n    assert!(arg0.parent().unwrap().is_dir(), \"arg0={arg0:?}\");\n    println!(\"spaced-crab-ok\");\n}\n",
    )?;
    write_forced_path_string_runner_config(&pkg, &custom_bin)?;
    let (state, store) = create_state_and_store(&root)?;
    let out = Command::new(&spaced_crab)
        .args(["run", "--offline"])
        .current_dir(&pkg)
        .env("TMPDIR", &space_tmp)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    let _ = fs::remove_dir_all(&space_tmp);
    let _ = fs::remove_dir_all(&root);
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("spaced-crab-ok"));
    Ok(())
}

#[test]
fn string_runner_with_spaces_in_crab_path_and_planted_tmpdir_succeeds() -> io::Result<()> {
    check_space_in_crab_path_with_string_runner_and_planted_tmpdir()
}

fn write_runner_path_and_doc_tools(
    shared: &Path,
    arg_proof: &Path,
    doc_log: &Path,
) -> io::Result<()> {
    write_wrapper_script(
        &shared.join("tools/empty_and_path_wrap.sh"),
        &format!(
            "#!/bin/sh\nif [ \"$#\" -lt 2 ] || [ -n \"$1\" ]; then exit 82; fi\nshift\nprintf '%s' \"$1\" > '{}'\nexec \"$@\"\n",
            arg_proof.display(),
        ),
    )?;
    write_wrapper_script(
        &shared.join("tools/cli_doc_wrap.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cli-doc-ok' > '{}'\nexec '{}' \"$@\"\n",
            doc_log.display(),
            pinned_or_path_rustdoc().display(),
        ),
    )
}

fn setup_symlinked_cli_config_fixture(
    root: &Path,
) -> io::Result<(PathBuf, String, PathBuf, PathBuf)> {
    let shared = root.join("external_shared");
    fs::create_dir_all(shared.join(".cargo"))?;
    fs::create_dir_all(shared.join("nested"))?;
    fs::create_dir_all(shared.join("tools"))?;
    let arg_proof = root.join("runner_arg1.proof");
    let doc_log = root.join("cli_file_doc.log");
    let pkg = write_bin_project(
        root,
        "tamper_pkg",
        "fn main() { println!(\"verified-runner-ran\"); }\n",
    )?;
    symlink(shared.join("nested"), pkg.join("cfg_link"))?;
    fs::write(
        pkg.join("src/lib.rs"),
        "/// ```\n/// assert_eq!(2 + 2, 4);\n/// ```\npub fn ok() {}\n",
    )?;
    write_runner_path_and_doc_tools(&shared, &arg_proof, &doc_log)?;
    fs::write(
        shared.join(".cargo/run.toml"),
        format!(
            "[target.{}]\nrunner = [\"./tools/empty_and_path_wrap.sh\", \"\"]\n\n[build]\nrustdoc = \"tools/cli_doc_wrap.sh\"\n",
            platform::host::HOST_TRIPLE
        ),
    )?;
    Ok((
        pkg,
        String::from("cfg_link/../.cargo/run.toml"),
        arg_proof,
        doc_log,
    ))
}

fn check_symlinked_cli_config_empty_arg_and_untrusted_target_dir() -> io::Result<()> {
    let root = fixture_dir("cli-cfg-tamper")?;
    let (pkg, cfg_arg, arg_proof, doc_log) = setup_symlinked_cli_config_fixture(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_crab_with_env(
        &pkg,
        &state,
        &store,
        &["run", "--offline", "--config", &cfg_arg],
        None,
    )?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("verified-runner-ran"));
    let recorded_path = fs::read_to_string(&arg_proof)?;
    assert!(
        recorded_path.ends_with("target/debug/tamper_pkg"),
        "recorded_path={recorded_path}"
    );
    let doc_out = run_crab_with_env(
        &pkg,
        &state,
        &store,
        &["test", "--doc", "--offline", "--config", &cfg_arg],
        None,
    )?;
    assert_ok_exit(&doc_out);
    assert_eq!(fs::read_to_string(&doc_log)?, "cli-doc-ok");
    fs::set_permissions(pkg.join("target/debug"), fs::Permissions::from_mode(0o777))?;
    let unsafe_out = run_crab_with_env(
        &pkg,
        &state,
        &store,
        &["run", "--offline", "--config", &cfg_arg],
        None,
    )?;
    let _ = fs::set_permissions(pkg.join("target/debug"), fs::Permissions::from_mode(0o755));
    let _ = fs::remove_dir_all(&root);
    assert_eq!(unsafe_out.status.code(), Some(101));
    Ok(())
}

#[test]
fn external_cli_config_file_preserves_empty_runner_arg_and_executes_verified_descriptor()
-> io::Result<()> {
    check_symlinked_cli_config_empty_arg_and_untrusted_target_dir()
}

fn count_receipt_json_files(receipts_dir: &Path) -> io::Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(receipts_dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            count += 1;
        }
    }
    Ok(count)
}

fn check_rustflags_print_link_args_persists_receipts() -> io::Result<()> {
    let root = fixture_dir("print-link-args")?;
    let pkg = write_bin_project(&root, "print_link_pkg", "fn main() {}\n")?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_crab_with_env(
        &pkg,
        &state,
        &store,
        &["build", "--offline"],
        Some("--print=link-args"),
    )?;
    assert_ok_exit(&out);
    let receipts_dir = pkg.join("target/crabinary/receipts");
    assert!(count_receipt_json_files(&receipts_dir)? >= 2);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn rustflags_compiling_print_link_args_persists_unit_and_command_receipts() -> io::Result<()> {
    check_rustflags_print_link_args_persists_receipts()
}
