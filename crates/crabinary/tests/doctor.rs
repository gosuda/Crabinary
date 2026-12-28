//! `crab doctor` against linked copies of the pin and of the host tools.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use platform::artifact::{DYNAMIC_LIBRARY_EXTENSION, OBJECT_INSPECTOR};
use platform::host::{HOST_TRIPLE, pin_in};

const MANIFEST: &str = "lib/rustlib/multirust-channel-manifest.toml";
const COMPONENTS: &str = "lib/rustlib/components";
const SELECTED_RELEASE: &str = "1.101.0 (4fe83d837 2026-12-22)";
const WRONG_RELEASE: &str = "1.99.0 (000000000 2026-01-01)";
const WRONG_COMMIT: &str = "0000000000000000000000000000000000000000";

fn real_pin() -> io::Result<PathBuf> {
    let rustup = match std::env::var_os("RUSTUP_HOME") {
        Some(path) => PathBuf::from(path),
        None => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".rustup"))
            .ok_or_else(|| io::Error::other("HOME is unset"))?,
    };
    Ok(pin_in(rustup))
}

fn is_named(path: &Path, prefix: &str, suffix: &str) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        name.starts_with(prefix) && name.ends_with(suffix)
    })
}

fn matching(directory: &Path, prefix: &str, suffix: &str) -> io::Result<PathBuf> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if is_named(&path, prefix, suffix) {
            return Ok(path);
        }
    }
    Err(io::Error::other(format!(
        "no {prefix}*{suffix} in {}",
        directory.display()
    )))
}

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> io::Result<Fixture> {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("doctor")
            .join(name);
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        let fixture = Fixture { root };
        fixture.link_pin()?;
        fixture.link_tools()?;
        Ok(fixture)
    }

    fn link_pin(&self) -> io::Result<()> {
        let real = real_pin()?;
        let files = [
            real.join("bin/rustc"),
            matching(
                &real.join("lib"),
                "librustc_driver-",
                DYNAMIC_LIBRARY_EXTENSION,
            )?,
            matching(
                &platform::artifact::target_dir(&real, HOST_TRIPLE).join("lib"),
                "libstd-",
                ".rlib",
            )?,
            platform::artifact::target_dir(&real, HOST_TRIPLE).join("bin/rust-lld"),
            real.join(MANIFEST),
            real.join(COMPONENTS),
        ];
        for file in files {
            let relative = file.strip_prefix(&real).map_err(io::Error::other)?;
            let link = self.pin().join(relative);
            fs::create_dir_all(link.with_file_name(""))?;
            symlink(file, link)?;
        }
        Ok(())
    }

    fn link_tools(&self) -> io::Result<()> {
        fs::create_dir_all(self.tools())?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        for tool in ["cc", OBJECT_INSPECTOR, "timeout"] {
            let found = std::env::split_paths(&path)
                .map(|directory| directory.join(tool))
                .find(|candidate| candidate.is_file())
                .ok_or_else(|| io::Error::other(format!("{tool} is not on PATH")))?;
            symlink(found, self.tools().join(tool))?;
        }
        let jq = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/jq");
        symlink(jq, self.tools().join("jq"))
    }

    fn pin(&self) -> PathBuf {
        pin_in(self.root.join(".rustup"))
    }

    fn tools(&self) -> PathBuf {
        self.root.join("tools")
    }

    fn remove_pin_file(&self, directory: &str, prefix: &str) -> io::Result<()> {
        fs::remove_file(matching(&self.pin().join(directory), prefix, "")?)
    }

    fn rewrite(&self, file: &str, from: &str, to: &str) -> io::Result<()> {
        let path = self.pin().join(file);
        let text = fs::read_to_string(&path)?;
        assert!(text.contains(from), "{file} lacks {from}");
        fs::remove_file(&path)?;
        fs::write(path, text.replace(from, to))
    }

    fn rewrite_pkg_rustc_version(&self, replacement: Option<&str>) -> io::Result<()> {
        let from = format!("[pkg.rustc]\nversion = \"{SELECTED_RELEASE}\"\n");
        let to = match replacement {
            Some(replacement) => format!("[pkg.rustc]\nversion = \"{replacement}\"\n"),
            None => "[pkg.rustc]\n".to_owned(),
        };
        self.rewrite(MANIFEST, &from, &to)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
        command
            .arg("doctor")
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", self.tools());
        command
    }

    fn doctor(&self) -> io::Result<Output> {
        self.command()
            .env("RUSTUP_HOME", self.root.join(".rustup"))
            .output()
    }
}

fn after_embedded(stderr: &str) -> &str {
    match stderr.split_once('\n') {
        Some((line, rest))
            if line.starts_with("embedded adapter ") && line.contains(" grants ") =>
        {
            rest
        }
        _ => "",
    }
}

fn failed_rows(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| line.ends_with(": missing") || line.ends_with(": differs"))
        .collect()
}

fn assert_healthy(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    let lines: Vec<&str> = stdout.lines().collect();
    let (items, versions) = lines.split_at(lines.len() - 3);
    assert_eq!(items.len(), 15, "{stdout}");
    assert!(items.iter().all(|line| line.ends_with(": ok")), "{stdout}");
    for (line, tool) in versions.iter().zip(["timeout", OBJECT_INSPECTOR, "jq"]) {
        assert!(line.starts_with(&format!("{tool} version: ")), "{stdout}");
    }
    let receipt = after_embedded(&stderr);
    assert_eq!(receipt.lines().count(), 1, "{stderr}");
    assert!(receipt.starts_with('{'), "{stderr}");
}

fn assert_finding(output: &Output, rows: &[&str]) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stdout}{stderr}");
    assert_eq!(failed_rows(&stdout), rows, "{stdout}");
    let label = rows[0]
        .rsplit_once(": ")
        .map_or(rows[0], |(label, _)| label);
    let diagnostic = format!("crab: doctor: pin check failed: {label}\n");
    let receipt = after_embedded(&stderr).strip_prefix(&diagnostic);
    assert!(
        receipt.is_some_and(|line| line.starts_with('{') && line.lines().count() == 1),
        "{stderr}"
    );
}

fn check_the_complete_pin_is_healthy_under_rustup_home_and_home() -> io::Result<()> {
    let fixture = Fixture::new("complete")?;
    assert_healthy(&fixture.doctor()?);
    assert_healthy(&fixture.command().env("HOME", &fixture.root).output()?);
    Ok(())
}

#[test]
fn the_complete_pin_is_healthy_under_rustup_home_and_home() -> io::Result<()> {
    check_the_complete_pin_is_healthy_under_rustup_home_and_home()
}

fn check_a_manifest_of_another_version_differs() -> io::Result<()> {
    let fixture = Fixture::new("version")?;
    fixture.rewrite(
        MANIFEST,
        "1.101.0 (4fe83d837 2026-12-22)",
        "1.99.0 (000000000 2026-01-01)",
    )?;
    assert_finding(&fixture.doctor()?, &["version: differs"]);
    Ok(())
}

#[test]
fn a_manifest_of_another_version_differs() -> io::Result<()> {
    check_a_manifest_of_another_version_differs()
}

fn check_an_agreeing_wrong_compiler_differs() -> io::Result<()> {
    let fixture = Fixture::new("agreeing-wrong-compiler")?;
    fixture.rewrite_pkg_rustc_version(Some(WRONG_RELEASE))?;
    let rustc = fixture.pin().join("bin/rustc");
    fs::remove_file(&rustc)?;
    fs::write(
        &rustc,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"-vV\" ]; then\n  echo \"rustc 1.99.0 (000000000 2026-01-01)\"\n  echo \"binary: rustc\"\n  echo \"commit-hash: {WRONG_COMMIT}\"\n  echo \"commit-date: 2026-01-01\"\n  echo \"host: x86_64-unknown-linux-gnu\"\n  echo \"release: 1.99.0\"\nfi\n"
        ),
    )?;
    fs::set_permissions(&rustc, fs::Permissions::from_mode(0o755))?;
    assert_finding(&fixture.doctor()?, &["version: differs"]);
    Ok(())
}

#[test]
fn an_agreeing_wrong_compiler_differs() -> io::Result<()> {
    check_an_agreeing_wrong_compiler_differs()
}

fn check_a_missing_pkg_rustc_version_is_missing() -> io::Result<()> {
    let fixture = Fixture::new("missing-pkg-rustc-version")?;
    fixture.rewrite_pkg_rustc_version(None)?;
    assert_finding(&fixture.doctor()?, &["version: missing"]);
    Ok(())
}

#[test]
fn a_missing_pkg_rustc_version_is_missing() -> io::Result<()> {
    check_a_missing_pkg_rustc_version_is_missing()
}

fn check_a_removed_component_is_missing() -> io::Result<()> {
    let fixture = Fixture::new("component")?;
    fixture.rewrite(COMPONENTS, "rust-src\n", "")?;
    assert_finding(&fixture.doctor()?, &["component rust-src: missing"]);
    Ok(())
}

#[test]
fn a_removed_component_is_missing() -> io::Result<()> {
    check_a_removed_component_is_missing()
}

fn check_a_removed_driver_is_missing() -> io::Result<()> {
    let fixture = Fixture::new("driver")?;
    fixture.remove_pin_file("lib", "librustc_driver-")?;
    assert_finding(&fixture.doctor()?, &["librustc_driver: missing"]);
    Ok(())
}

#[test]
fn a_removed_driver_is_missing() -> io::Result<()> {
    check_a_removed_driver_is_missing()
}

fn check_a_removed_standard_library_is_missing() -> io::Result<()> {
    let fixture = Fixture::new("std")?;
    fixture.remove_pin_file(&format!("lib/rustlib/{HOST_TRIPLE}/lib"), "libstd-")?;
    assert_finding(&fixture.doctor()?, &["std: missing"]);
    Ok(())
}

#[test]
fn a_removed_standard_library_is_missing() -> io::Result<()> {
    check_a_removed_standard_library_is_missing()
}

fn check_a_removed_linker_is_missing() -> io::Result<()> {
    let fixture = Fixture::new("linker")?;
    fixture.remove_pin_file(&format!("lib/rustlib/{HOST_TRIPLE}/bin"), "rust-lld")?;
    assert_finding(&fixture.doctor()?, &["rust-lld: missing"]);
    Ok(())
}

#[test]
fn a_removed_linker_is_missing() -> io::Result<()> {
    check_a_removed_linker_is_missing()
}

fn check_a_path_without_cc_is_a_finding() -> io::Result<()> {
    let fixture = Fixture::new("cc")?;
    fs::remove_file(fixture.tools().join("cc"))?;
    assert_finding(&fixture.doctor()?, &["cc: missing"]);
    Ok(())
}

#[test]
fn a_path_without_cc_is_a_finding() -> io::Result<()> {
    check_a_path_without_cc_is_a_finding()
}

fn check_a_path_without_object_inspector_fails_the_item_and_the_version() -> io::Result<()> {
    let fixture = Fixture::new(OBJECT_INSPECTOR)?;
    fs::remove_file(fixture.tools().join(OBJECT_INSPECTOR))?;
    assert_finding(
        &fixture.doctor()?,
        &[
            &format!("{OBJECT_INSPECTOR}: missing"),
            &format!("{OBJECT_INSPECTOR} version: missing"),
        ],
    );
    Ok(())
}

#[test]
fn a_path_without_object_inspector_fails_the_item_and_the_version() -> io::Result<()> {
    check_a_path_without_object_inspector_fails_the_item_and_the_version()
}
