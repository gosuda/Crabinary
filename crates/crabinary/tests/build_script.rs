//! Cargo rebuild inputs of the pin-binding build script.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use receipt::digest::Digest;

const FIRST_VERSION: &[u8] = b"rustc 1.101.0 (0000000000000000000000000000000000000001 2026-12-22)\nbinary: rustc\ncommit-hash: 0000000000000000000000000000000000000001\ncommit-date: 2026-12-22\nhost: x86_64-unknown-linux-gnu\nrelease: 1.101.0\nLLVM version: 23.1.8\n";
const SECOND_VERSION: &[u8] = b"rustc 1.101.0 (0000000000000000000000000000000000000002 2026-12-22)\nbinary: rustc\ncommit-hash: 0000000000000000000000000000000000000002\ncommit-date: 2026-12-22\nhost: x86_64-unknown-linux-gnu\nrelease: 1.101.0\nLLVM version: 23.1.8\n";

fn repository() -> io::Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::other("the crate manifest has no repository root"))
}

fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)?;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)
}

fn real_rustc() -> io::Result<PathBuf> {
    let rustup = if let Some(path) = std::env::var_os("RUSTUP_HOME") {
        PathBuf::from(path)
    } else {
        let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?;
        PathBuf::from(home).join(".rustup")
    };
    Ok(platform::host::pin_in(rustup).join("bin/rustc"))
}

fn fake_home(root: &Path, name: &str, output: &[u8]) -> io::Result<PathBuf> {
    let home = root.join(name);
    if home.exists() {
        fs::remove_dir_all(&home)?;
    }
    let rustc = platform::host::pin_in(home.join(".rustup")).join("bin/rustc");
    fs::create_dir_all(
        rustc
            .parent()
            .ok_or_else(|| io::Error::other("rustc has no parent"))?,
    )?;
    let text = format!(
        "#!/bin/sh\nif [ \"${{1:-}}\" = -vV ]; then\nprintf '%s' '{}'\nelse\nexec '{}' \"$@\"\nfi\n",
        String::from_utf8_lossy(output),
        real_rustc()?.display()
    );
    write_executable(&rustc, &text)?;
    Ok(home)
}

fn copy_corpus(repository: &Path, fixture: &Path) -> io::Result<()> {
    let source = repository.join("crates/gate/corpus");
    let target = fixture.join("crates/gate/corpus");
    fs::create_dir_all(target.join("population"))?;
    for file in [
        "manifest.json",
        "epochs.json",
        "stage_versions.json",
        "population/README",
    ] {
        fs::copy(source.join(file), target.join(file))?;
    }
    Ok(())
}

fn write_package(repository: &Path, package: &Path) -> io::Result<()> {
    fs::create_dir_all(package.join("src"))?;
    fs::copy(
        repository.join("crates/crabinary/build.rs"),
        package.join("build.rs"),
    )?;
    fs::copy(
        repository.join("crates/crabinary/src/binding_inputs.rs"),
        package.join("src/binding_inputs.rs"),
    )?;
    fs::write(package.join("src/lib.rs"), "")?;
    fs::write(
        package.join("Cargo.toml"),
        format!(
            "[package]\nname = \"home-cache-probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n\
             [build-dependencies]\nreceipt = {{ path = \"{}\" }}\nplatform = {{ path = \"{}\" }}\n",
            repository.join("crates/receipt").display(),
            repository.join("crates/platform").display()
        ),
    )
}

fn write_cargo_config(repository: &Path, fixture: &Path) -> io::Result<()> {
    fs::create_dir_all(fixture.join(".cargo"))?;
    fs::write(
        fixture.join(".cargo/config.toml"),
        format!(
            "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\
             [source.vendored-sources]\ndirectory = \"{}\"\n",
            repository.join("vendor").display()
        ),
    )?;
    fs::copy(
        repository.join("rust-toolchain.toml"),
        fixture.join("rust-toolchain.toml"),
    )?;
    Ok(())
}

fn write_fixture(root: &Path) -> io::Result<PathBuf> {
    let repository = repository()?;
    let fixture = root.join("home-cache");
    fs::create_dir_all(&fixture)?;
    write_package(&repository, &fixture.join("crates/crabinary"))?;
    write_cargo_config(&repository, &fixture)?;
    copy_corpus(&repository, &fixture)?;
    Ok(fixture)
}

fn build(fixture: &Path, home: &Path) -> io::Result<Output> {
    build_with_rustup_home(fixture, home, None)
}

fn build_with_rustup_home(
    fixture: &Path,
    home: &Path,
    rustup_home: Option<&Path>,
) -> io::Result<Output> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args([
            "build",
            "--offline",
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(fixture.join("crates/crabinary"))
        .env("HOME", home)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", fixture.join("target"))
        .env("RUSTC", real_rustc()?)
        .env_remove("RUSTUP_HOME");
    if let Some(rustup_home) = rustup_home {
        command.env("RUSTUP_HOME", rustup_home);
    }
    command.output()
}

#[derive(serde::Deserialize)]
struct BuildMessage {
    reason: String,
    out_dir: Option<PathBuf>,
}

fn binding_text(messages: &[u8]) -> io::Result<String> {
    let mut binding = None;
    for line in messages
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let message: BuildMessage = sonic_rs::from_slice(line).map_err(io::Error::other)?;
        if message.reason != "build-script-executed" {
            continue;
        }
        let directory = message
            .out_dir
            .ok_or_else(|| io::Error::other("build script without out_dir"))?;
        let path = directory.join("binding.rs");
        if path.try_exists()? && binding.replace(path).is_some() {
            return Err(io::Error::other(
                "multiple generated bindings in this build",
            ));
        }
    }
    fs::read_to_string(binding.ok_or_else(|| io::Error::other("no generated binding.rs"))?)
}

fn pin_digest(source: &str) -> io::Result<&str> {
    let rest = source
        .strip_prefix("const PIN_DIGEST: &str = \"")
        .ok_or_else(|| io::Error::other("generated binding lacks the pin prefix"))?;
    rest.split_once('"')
        .map(|(digest, _)| digest)
        .ok_or_else(|| io::Error::other("generated binding lacks the pin suffix"))
}

fn build_digest(fixture: &Path, home: &Path) -> io::Result<String> {
    let output = build(fixture, home)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    Ok(pin_digest(&binding_text(&output.stdout)?)?.to_owned())
}

fn check_a_changed_home_rebuilds_the_embedded_pin() -> io::Result<()> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("changed-home");
    let fixture = write_fixture(&root)?;
    let first_home = fake_home(&root, "first", FIRST_VERSION)?;
    let second_home = fake_home(&root, "second", SECOND_VERSION)?;
    assert_eq!(
        build_digest(&fixture, &first_home)?,
        Digest::of(FIRST_VERSION).to_hex()
    );
    assert_eq!(
        build_digest(&fixture, &second_home)?,
        Digest::of(SECOND_VERSION).to_hex()
    );
    Ok(())
}

fn check_an_empty_rustup_home_falls_back_to_the_user_home() -> io::Result<()> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("empty-rustup-home");
    let fixture = write_fixture(&root)?;
    let home = fake_home(&root, "home", FIRST_VERSION)?;
    let output = build_with_rustup_home(&fixture, &home, Some(Path::new("")))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        pin_digest(&binding_text(&output.stdout)?)?,
        Digest::of(FIRST_VERSION).to_hex()
    );
    Ok(())
}

#[test]
fn an_empty_rustup_home_falls_back_to_the_user_home() -> io::Result<()> {
    check_an_empty_rustup_home_falls_back_to_the_user_home()
}

#[test]
fn a_changed_home_rebuilds_the_embedded_pin() -> io::Result<()> {
    check_a_changed_home_rebuilds_the_embedded_pin()
}
