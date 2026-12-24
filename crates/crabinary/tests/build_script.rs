//! Cargo rebuild inputs of the pin-binding build script.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use receipt::digest::Digest;

const TOOLCHAIN: &str = "toolchains/1.100.1-x86_64-unknown-linux-gnu";
const FIRST_VERSION: &[u8] = b"rustc 1.100.1 (0000000000000000000000000000000000000001 2026-11-25)\nbinary: rustc\ncommit-hash: 0000000000000000000000000000000000000001\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5\n";
const SECOND_VERSION: &[u8] = b"rustc 1.100.1 (0000000000000000000000000000000000000002 2026-11-25)\nbinary: rustc\ncommit-hash: 0000000000000000000000000000000000000002\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5\n";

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
    Ok(rustup.join(TOOLCHAIN).join("bin/rustc"))
}

fn fake_home(root: &Path, name: &str, output: &[u8]) -> io::Result<PathBuf> {
    let home = root.join(name);
    let rustc = home.join(".rustup").join(TOOLCHAIN).join("bin/rustc");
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
             [build-dependencies]\nreceipt = {{ path = \"{}\" }}\n",
            repository.join("crates/receipt").display()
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

fn clear_fixture(fixture: &Path) -> io::Result<()> {
    for entry in fs::read_dir(fixture)? {
        let entry = entry?;
        if entry.file_name() == OsStr::new("target") {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn clear_stale_build_output(fixture: &Path) -> io::Result<()> {
    let build = fixture.join("target/debug/build");
    let entries = match fs::read_dir(&build) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let stale_paths: Vec<PathBuf> = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with("home-cache-probe-"))
        })
        .collect();
    for path in stale_paths {
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn write_fixture(root: &Path) -> io::Result<PathBuf> {
    let repository = repository()?;
    let fixture = root.join("home-cache");
    if fixture.exists() {
        clear_fixture(&fixture)?;
    }
    clear_stale_build_output(&fixture)?;
    write_package(&repository, &fixture.join("crates/crabinary"))?;
    write_cargo_config(&repository, &fixture)?;
    copy_corpus(&repository, &fixture)?;
    Ok(fixture)
}

fn build(fixture: &Path, home: &Path) -> io::Result<Output> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    Command::new(cargo)
        .args(["build", "--offline"])
        .current_dir(fixture.join("crates/crabinary"))
        .env("HOME", home)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", fixture.join("target"))
        .env("RUSTC", real_rustc()?)
        .env_remove("RUSTUP_HOME")
        .output()
}

fn package_binding(package: &Path) -> io::Result<Option<PathBuf>> {
    for unit in fs::read_dir(package)? {
        let binding = unit?.path().join("out/binding.rs");
        if binding.is_file() {
            return Ok(Some(binding));
        }
    }
    Ok(None)
}

fn binding_text(fixture: &Path) -> io::Result<String> {
    let build = fixture.join("target/debug/build");
    for package in fs::read_dir(&build)? {
        if let Some(binding) = package_binding(&package?.path())? {
            return fs::read_to_string(binding);
        }
    }
    Err(io::Error::other("no generated binding.rs"))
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
    Ok(pin_digest(&binding_text(fixture)?)?.to_owned())
}

fn check_a_changed_home_rebuilds_the_embedded_pin() -> io::Result<()> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let fixture = write_fixture(root)?;
    let first_home = fake_home(root, "first", FIRST_VERSION)?;
    let second_home = fake_home(root, "second", SECOND_VERSION)?;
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

#[test]
fn a_changed_home_rebuilds_the_embedded_pin() -> io::Result<()> {
    check_a_changed_home_rebuilds_the_embedded_pin()
}
