//! Test fixture helpers for `cargo_capture_hardening`.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

pub(crate) fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("capture-hardening-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

pub(crate) fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

pub(crate) fn assert_ok_exit(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

pub(crate) fn write_lib_project(root: &Path, name: &str) -> io::Result<PathBuf> {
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

pub(crate) fn write_bin_project(root: &Path, name: &str, main_body: &str) -> io::Result<PathBuf> {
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

pub(crate) fn run_crab(
    cwd: &Path,
    state: &Path,
    store: &Path,
    args: &[&str],
    extra_env: Option<(&str, &Path)>,
) -> io::Result<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crab"));
    cmd.args(args)
        .current_dir(cwd)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR");
    if let Some((key, val)) = extra_env {
        cmd.env(key, val);
    }
    cmd.output()
}

pub(crate) fn run_in_detached_pty(pkg: &Path, state: &Path, store: &Path) -> io::Result<Output> {
    let py = concat!(
        "import os, pty, subprocess, sys\n",
        "m, s = pty.openpty()\n",
        "p = subprocess.Popen([sys.argv[1], 'run', '--offline'], stdin=subprocess.DEVNULL, stdout=s, stderr=s, start_new_session=True)\n",
        "os.close(s)\n",
        "buf = bytearray()\n",
        "while True:\n",
        "    try:\n",
        "        c = os.read(m, 4096)\n",
        "        if not c: break\n",
        "        buf.extend(c)\n",
        "    except OSError:\n",
        "        break\n",
        "os.close(m)\n",
        "rc = p.wait()\n",
        "sys.stdout.buffer.write(buf)\n",
        "sys.exit(rc)\n",
    );
    Command::new("python3")
        .args(["-c", py, env!("CARGO_BIN_EXE_crab")])
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

pub(crate) fn remove_unit_receipts(pkg: &Path) -> io::Result<()> {
    for entry in fs::read_dir(pkg.join("target/crabinary/receipts"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub(crate) fn write_configured_runner_fixture(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let pkg = write_bin_project(
        root,
        "runner_gated_app",
        "fn main() { std::fs::write(\"app_ran.txt\", \"1\").unwrap(); println!(\"app-ok\"); }\n",
    )?;
    let proof = root.join("runner_proof.txt");
    let wrapper = root.join("wrap.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s' \"$1\" > '{}'\nexec \"$@\"\n",
            proof.display()
        ),
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    fs::create_dir_all(pkg.join(".cargo"))?;
    fs::write(
        pkg.join(".cargo/config.toml"),
        format!(
            "[target.{}]\nrunner = \"{}\"\n",
            platform::host::HOST_TRIPLE,
            wrapper.display()
        ),
    )?;
    Ok((pkg, proof))
}

pub(crate) fn write_forever_test_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("tty_pipe_pkg");
    fs::create_dir_all(pkg.join("src"))?;
    fs::create_dir_all(pkg.join("tests"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"tty_pipe_pkg\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(pkg.join("src/lib.rs"), "pub fn one() -> u8 { 1 }\n")?;
    fs::write(
        pkg.join("tests/forever.rs"),
        concat!(
            "use std::io::Write as _;\n",
            "#[test]\n",
            "fn forever() {\n",
            "    let path = std::env::var(\"EFFECT_FILE\").unwrap();\n",
            "    for idx in 0_u32..1_000_000 {\n",
            "        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();\n",
            "        writeln!(f, \"{idx}\").unwrap();\n",
            "        writeln!(std::io::stdout().lock(), \"tick\").ok();\n",
            "        std::thread::sleep(std::time::Duration::from_millis(5));\n",
            "    }\n",
            "}\n",
        ),
    )?;
    Ok(pkg)
}

pub(crate) fn wait_for_lines(path: &Path, minimum: usize) -> io::Result<()> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if fs::read_to_string(path).map_or(0, |t| t.lines().count()) >= minimum {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "no effect lines"))
}

pub(crate) fn wait_child(child: &mut Child, limit: Duration) -> io::Result<ExitStatus> {
    let start = Instant::now();
    while start.elapsed() < limit {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(io::Error::new(io::ErrorKind::TimedOut, "child hung"))
}

pub(crate) fn spawn_with_pty_stdin(
    pkg: &Path,
    state: &Path,
    store: &Path,
    effect: &Path,
) -> io::Result<Child> {
    let py = concat!(
        "import os, pty, sys\n",
        "m, s = pty.openpty()\n",
        "os.dup2(s, 0)\n",
        "os.close(s)\n",
        "os.execv(sys.argv[1], [sys.argv[1], 'test', '--offline', '--', '--nocapture'])\n",
    );
    Command::new("python3")
        .args(["-c", py, env!("CARGO_BIN_EXE_crab")])
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env("EFFECT_FILE", effect)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}
