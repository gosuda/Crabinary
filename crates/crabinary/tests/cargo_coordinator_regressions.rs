//! S1 Cargo coordinator regressions: configured target directories on read-only trees, `RUSTFLAGS` profile overrides, interactive `crab run` stdout streaming, and cross-policy output-index preservation.
#![cfg(unix)]

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding};
use receipt::keys::Pin;
use receipt::receipt::Receipt;
use receipt::request::{CommandRequest, RequestDigest};
use receipt::snapshot::Saved;
use serde::Serialize;

#[derive(Serialize)]
struct RevocationRow {
    binding: Binding,
    capability: Capability,
}

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-coord-reg-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn current_pin() -> io::Result<Pin> {
    let rustup =
        platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup unavailable"))?;
    let rustc = platform::host::pin_in(rustup).join("bin/rustc");
    let out = Command::new(rustc).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

fn write_lib_project(root: &Path, name: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
        ),
    )?;
    fs::write(
        pkg.join("src/lib.rs"),
        "#[must_use]\npub fn answer() -> i32 { 42 }\n",
    )?;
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

fn read_canonical_receipt(path: &Path) -> io::Result<Receipt<Saved>> {
    let bytes = fs::read(path)?;
    let parsed: Receipt<Saved> = canonical::from_slice(&bytes).map_err(io::Error::other)?;
    let round_trip = canonical::to_vec(&parsed).map_err(io::Error::other)?;
    assert_eq!(round_trip, bytes);
    Ok(parsed)
}

fn set_tree_mode(dir: &Path, dir_mode: u32, file_mode: u32) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            set_tree_mode(&path, dir_mode, file_mode)?;
        } else {
            fs::set_permissions(&path, fs::Permissions::from_mode(file_mode))?;
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(dir_mode))
}

fn expected_command_receipt(
    pkg: &Path,
    target_dir: &Path,
    command: &str,
    args: &[&str],
) -> io::Result<PathBuf> {
    expected_command_receipt_with_profile(pkg, target_dir, command, args, "dev")
}

fn expected_command_receipt_with_profile(
    pkg: &Path,
    target_dir: &Path,
    command: &str,
    args: &[&str],
    profile: &str,
) -> io::Result<PathBuf> {
    let os_args: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
    let req = RequestDigest::of(&CommandRequest {
        command,
        args: &os_args,
        cwd: pkg,
        workspace: pkg,
        target_dir,
        profile,
        pin: current_pin()?,
    })?;
    Ok(target_dir
        .join("crabinary/receipts")
        .join(format!("{}.json", req.digest().to_hex())))
}

fn prepare_readonly_configured_pkg(root: &Path) -> io::Result<PathBuf> {
    let pkg = write_lib_project(root, "readonly_pkg")?;
    fs::write(
        pkg.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"readonly_pkg\"\nversion = \"0.1.0\"\n",
    )?;
    fs::create_dir_all(pkg.join(".cargo"))?;
    fs::write(
        pkg.join(".cargo/config.toml"),
        "[build]\ntarget-dir = \"../actual-target\"\n",
    )?;
    set_tree_mode(&pkg, 0o555, 0o444)?;
    Ok(pkg)
}

fn check_readonly_workspace_honors_config_target_dir() -> io::Result<()> {
    let root = fixture_dir("readonly-target-dir")?;
    let pkg = prepare_readonly_configured_pkg(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let cli_arg = "--config=build.target-dir=\"../cli-target\"";
    let first = run_crab(&pkg, &state, &store, &["build", "--locked", "--offline"]);
    let second = run_crab(
        &pkg,
        &state,
        &store,
        &["build", "--locked", "--offline", cli_arg],
    );
    set_tree_mode(&pkg, 0o755, 0o644)?;
    assert_readonly_outcomes(&root, &pkg, &first?, &second?, cli_arg)?;
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn assert_readonly_outcomes(
    root: &Path,
    pkg: &Path,
    first: &Output,
    second: &Output,
    cli_arg: &str,
) -> io::Result<()> {
    assert_ok_exit(first);
    assert_ok_exit(second);
    assert!(!pkg.join("target").exists());
    verify_target_dir_receipt(pkg, &root.join("actual-target"), &["--locked", "--offline"])?;
    verify_target_dir_receipt(
        pkg,
        &root.join("cli-target"),
        &["--locked", "--offline", cli_arg],
    )
}

fn verify_target_dir_receipt(pkg: &Path, target_dir: &Path, args: &[&str]) -> io::Result<()> {
    let policy_hex = fs::read_to_string(target_dir.join("crabinary/policy"))?;
    let receipt_path = expected_command_receipt(pkg, target_dir, "build", args)?;
    let cmd_receipt = read_canonical_receipt(&receipt_path)?;
    assert_eq!(cmd_receipt.policy(), Some(policy_hex.as_str()));
    assert_eq!(cmd_receipt.units().unwrap_or(&[]).len(), 1);
    assert!(fs::read_to_string(&receipt_path)?.contains("\"exit_status\":0"));
    Ok(())
}

#[test]
fn readonly_workspace_honors_cargo_config_and_cli_target_dir() -> io::Result<()> {
    check_readonly_workspace_honors_config_target_dir()
}

fn check_rustflags_overrides_keep_receipt_profile_valid() -> io::Result<()> {
    let root = fixture_dir("rustflags-override")?;
    let pkg = write_lib_project(&root, "flags_pkg")?;
    let (state, store) = create_state_and_store(&root)?;
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--offline"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env("RUSTFLAGS", "-C opt-level=1 -C debuginfo=0")
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    let receipt_path =
        expected_command_receipt(&pkg, &pkg.join("target"), "build", &["--offline"])?;
    let cmd = read_canonical_receipt(&receipt_path)?;
    assert_eq!(cmd.units().unwrap_or(&[]).len(), 1);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn rustflags_opt_level_and_debuginfo_overrides_keep_receipt_profile_valid() -> io::Result<()> {
    check_rustflags_overrides_keep_receipt_profile_valid()
}

fn check_clustered_short_release_selects_the_release_profile() -> io::Result<()> {
    let root = fixture_dir("clustered-release")?;
    let pkg = write_lib_project(&root, "clustered_release_pkg")?;
    let (state, store) = create_state_and_store(&root)?;
    let args = ["build", "--offline", "-qr"];
    let out = run_crab(&pkg, &state, &store, &args)?;
    assert_ok_exit(&out);
    let receipt_path = expected_command_receipt_with_profile(
        &pkg,
        &pkg.join("target"),
        "build",
        &args[1..],
        "release",
    )?;
    let cmd = read_canonical_receipt(&receipt_path)?;
    assert_eq!(cmd.units().unwrap_or(&[]).len(), 1);
    assert!(
        !expected_command_receipt_with_profile(
            &pkg,
            &pkg.join("target"),
            "build",
            &args[1..],
            "dev",
        )?
        .exists()
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn clustered_short_release_selects_the_release_profile() -> io::Result<()> {
    check_clustered_short_release_selects_the_release_profile()
}

fn write_interactive_bin_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("prompt_app");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"prompt_app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        "use std::io::{self, BufRead as _, Write as _};\nfn main() {\n    print!(\"prompt> \");\n    io::stdout().flush().unwrap();\n    let mut line = String::new();\n    io::stdin().lock().read_line(&mut line).unwrap();\n    println!(\"echo:{}\", line.trim());\n}\n",
    )?;
    Ok(pkg)
}

fn spawn_interactive_crab_run(pkg: &Path, state: &Path, store: &Path) -> io::Result<Child> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["run", "--offline"])
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

fn exchange_prompt_and_reply(child: &mut Child) -> io::Result<String> {
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing child stdout"))?;
    let mut prompt = [0_u8; 8];
    stdout.read_exact(&mut prompt)?;
    assert_eq!(&prompt, b"prompt> ");
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing child stdin"))?;
    stdin.write_all(b"world\n")?;
    drop(stdin);
    let mut rest = String::new();
    stdout.read_to_string(&mut rest)?;
    Ok(rest)
}

fn check_interactive_crab_run_streams_prompt_live() -> io::Result<()> {
    let root = fixture_dir("interactive-run")?;
    let pkg = write_interactive_bin_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let mut child = spawn_interactive_crab_run(&pkg, &state, &store)?;
    let reply = exchange_prompt_and_reply(&mut child)?;
    let status = child.wait()?;
    assert_eq!(status.code(), Some(0));
    assert_eq!(reply, "echo:world\n");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn interactive_crab_run_streams_prompt_before_stdin_closes() -> io::Result<()> {
    check_interactive_crab_run_streams_prompt_live()
}

fn write_authority_with_ledger(state_dir: &Path, pin: Pin) -> io::Result<()> {
    let auth = state_dir.join("crabinary/authority");
    fs::create_dir_all(&auth)?;
    fs::set_permissions(
        state_dir.join("crabinary"),
        fs::Permissions::from_mode(0o700),
    )?;
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o700))?;
    let cap: Capability = "generate.core".parse().map_err(io::Error::other)?;
    let row = RevocationRow {
        binding: Binding::new(
            pin,
            BOOTSTRAP_TARGET.to_owned(),
            Digest::of(b"corpus"),
            Digest::of(b"population"),
            String::from("0.1.40"),
            1,
        ),
        capability: cap,
    };
    let line = canonical::to_line(&row).map_err(io::Error::other)?;
    let rev_path = auth.join("revocations");
    fs::write(&rev_path, line)?;
    fs::set_permissions(&rev_path, fs::Permissions::from_mode(0o600))
}

fn build_and_read_policy(pkg: &Path, state: &Path, store: &Path) -> io::Result<String> {
    assert_ok_exit(&run_crab(pkg, state, store, &["build", "--offline"])?);
    fs::read_to_string(pkg.join("target/crabinary/policy"))
}

fn check_alternating_authorities_preserve_cached_output_indices() -> io::Result<()> {
    let root = fixture_dir("policy-switch")?;
    let pkg = write_lib_project(&root, "switch_pkg")?;
    let (state_p, store) = create_state_and_store(&root)?;
    let state_q = root.join("state_q");
    write_authority_with_ledger(&state_q, current_pin()?)?;

    let policy_p = build_and_read_policy(&pkg, &state_p, &store)?;
    let policy_q = build_and_read_policy(&pkg, &state_q, &store)?;
    assert_ne!(policy_p, policy_q);

    let third = run_crab(
        &pkg,
        &state_p,
        &store,
        &["build", "--offline", "--message-format=json"],
    )?;
    assert_ok_exit(&third);
    assert!(String::from_utf8_lossy(&third.stdout).contains("\"fresh\":true"));
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn alternating_authorities_preserve_cached_output_indices_across_policies() -> io::Result<()> {
    check_alternating_authorities_preserve_cached_output_indices()
}
