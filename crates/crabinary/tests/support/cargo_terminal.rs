//! Shared helpers for interactive-terminal Cargo integration tests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use receipt::digest::Digest;
use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};

pub(crate) fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-terminal-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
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

pub(crate) fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

pub(crate) fn current_pin() -> io::Result<Pin> {
    let rustup =
        platform::host::rustup_home().ok_or_else(|| io::Error::other("rustup unavailable"))?;
    let rustc = platform::host::pin_in(rustup).join("bin/rustc");
    let out = Command::new(rustc).arg("-vV").output()?;
    Ok(Pin::new(Digest::of(&out.stdout)))
}

pub(crate) fn expected_command_receipt(pkg: &Path, args: &[&str]) -> io::Result<PathBuf> {
    let os_args = args
        .iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    let target_dir = pkg.join("target");
    let req = RequestDigest::of(&CommandRequest {
        command: "run",
        args: &os_args,
        cwd: pkg,
        workspace: pkg,
        target_dir: &target_dir,
        profile: "dev",
        pin: current_pin()?,
    })?;
    Ok(target_dir
        .join("crabinary/receipts")
        .join(format!("{}.json", req.digest().to_hex())))
}

pub(crate) fn assert_ok_exit(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub(crate) fn run_in_terminal(
    pkg: &Path,
    state: &Path,
    store: &Path,
    args: &[&str],
) -> io::Result<Output> {
    let crab = shell_quote(env!("CARGO_BIN_EXE_crab"));
    let words = args
        .iter()
        .map(|word| shell_quote(word))
        .collect::<Vec<_>>()
        .join(" ");
    let command_line = format!("{crab} {words}");
    Command::new("script")
        .args(["-q", "-e", "-c", &command_line, "/dev/null"])
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

pub(crate) fn write_interactive_run_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("interactive_run");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        concat!(
            "[package]\n",
            "name = \"interactive_run\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "default-run = \"interactive_run\"\n\n",
            "[workspace]\n\n",
            "[[bin]]\n",
            "name = \"interactive_run\"\n",
            "path = \"src/main.rs\"\n\n",
            "[[bin]]\n",
            "name = \"unrelated\"\n",
            "path = \"src/unrelated.rs\"\n",
        ),
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        concat!(
            "use std::io::IsTerminal as _;\n",
            "fn main() {\n",
            "    let args = std::env::args().skip(1).collect::<Vec<_>>().join(\",\");\n",
            "    let stat = std::fs::read_to_string(\"/proc/self/stat\").unwrap();\n",
            "    let tail = stat.rsplit_once(')').unwrap().1.trim();\n",
            "    let fields = tail.split_whitespace().collect::<Vec<_>>();\n",
            "    println!(\"args:{args}\");\n",
            "    println!(\"jobcontrol:{}\", fields[2] == fields[5]);\n",
            "    println!(\"tty:{}\", std::io::stdout().is_terminal());\n",
            "}\n",
        ),
    )?;
    fs::write(
        pkg.join("src/unrelated.rs"),
        "fn main() { compile_error_if_used(); }\n",
    )?;
    Ok(pkg)
}

pub(crate) fn write_marker_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("validated_run");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        concat!(
            "[package]\n",
            "name = \"validated_run\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n\n",
            "[workspace]\n",
        ),
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        concat!(
            "fn main() {\n",
            "    std::fs::write(\"marker.txt\", \"ran\").unwrap();\n",
            "    println!(\"marker-written\");\n",
            "}\n",
        ),
    )?;
    Ok(pkg)
}

pub(crate) fn write_doctest_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("doctest_run");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        concat!(
            "[package]\n",
            "name = \"doctest_run\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n\n",
            "[workspace]\n",
        ),
    )?;
    fs::write(
        pkg.join("src/lib.rs"),
        concat!(
            "/// ```\n",
            "/// assert_eq!(doctest_run::answer(), 42);\n",
            "/// std::fs::write(\"doc-marker.txt\", \"ran\").unwrap();\n",
            "/// ```\n",
            "pub fn answer() -> i32 { 42 }\n",
        ),
    )?;
    Ok(pkg)
}
