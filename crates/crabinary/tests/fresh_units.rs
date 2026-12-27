//! Two `crab test` runs of one package into two target directories over one Cargo build directory.
//!
//! Cargo takes `rustdoc` from `PATH`, where a rustup proxy can select another toolchain. That
//! `rustdoc` cannot read the pinned compiler's proc-macro metadata (`E0786`), so the doctest step
//! must run the pinned one. In the second run Cargo reports every unit fresh, so each unit must
//! still resolve its receipt.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::LazyLock;

/// The runs into `first` and then `second`, made once for both tests.
static RUNS: LazyLock<io::Result<[Output; 2]>> = LazyLock::new(run_twice);

/// A library with a build script that derives from a path proc-macro, and unit tests and doctests
/// the derived item. `path/rustdoc` runs the rustup default toolchain's `rustdoc`, which fails with
/// `E0786` when that is not the pin; a default equal to the pin is stood in for by a failure.
fn derived_package() -> io::Result<PathBuf> {
    let package = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fresh-units");
    let _ = fs::remove_dir_all(&package);
    for dir in ["src", "derive/src", "path"] {
        fs::create_dir_all(package.join(dir))?;
    }
    for (file, text) in [
        (
            "Cargo.toml",
            "[package]\nname = \"derived\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
             [dependencies]\ngreeting_derive = { path = \"derive\" }\n[workspace]\n",
        ),
        (
            "build.rs",
            "fn main() {\n    println!(\"cargo::rerun-if-changed=build.rs\");\n}\n",
        ),
        (
            "src/lib.rs",
            "/// ```\n/// assert_eq!(derived::S::greeting(), 7);\n/// ```\n\
             #[derive(greeting_derive::Greeting)]\npub struct S;\n\
             #[cfg(test)]\nmod tests {\n\
             \x20   #[test]\n    fn greets() {\n        assert_eq!(super::S::greeting(), 7);\n    }\n}\n",
        ),
        (
            "derive/Cargo.toml",
            "[package]\nname = \"greeting_derive\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
             [lib]\nproc-macro = true\n",
        ),
        (
            "derive/src/lib.rs",
            "#[proc_macro_derive(Greeting)]\n\
             pub fn greeting(_: proc_macro::TokenStream) -> proc_macro::TokenStream {\n\
             \x20   \"impl S { pub fn greeting() -> u8 { 7 } }\".parse().unwrap_or_default()\n}\n",
        ),
        (
            "path/rustdoc",
            "#!/bin/sh\n\
             default=$(rustup default | cut -d' ' -f1)\n\
             rustdoc=$(rustup which --toolchain \"$default\" rustdoc)\n\
             case $(\"$rustdoc\" -V) in 'rustdoc 1.100.1 '*) echo 'foreign rustdoc from PATH' >&2; exit 1 ;; esac\n\
             exec \"$rustdoc\" \"$@\"\n",
        ),
    ] {
        fs::write(package.join(file), text)?;
    }
    fs::set_permissions(
        package.join("path/rustdoc"),
        fs::Permissions::from_mode(0o755),
    )?;
    Ok(package)
}

fn crab_test(package: &Path, path: &OsStr, target: &str) -> io::Result<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .args(["test", "--offline"])
        .current_dir(package)
        .env_clear()
        .env("PATH", path);
    if let Some(home) = std::env::var_os("HOME") {
        command.env("HOME", home);
    }
    command
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_BUILD_BUILD_DIR", package.join("build"))
        .env("CARGO_TARGET_DIR", package.join(target))
        .env("CRABINARY_STORE", package.join("store"))
        .env("XDG_STATE_HOME", package.join("state"))
        .output()
}

fn run_twice() -> io::Result<[Output; 2]> {
    let package = derived_package()?;
    let mut path = package.join("path").into_os_string();
    if let Some(inherited) = std::env::var_os("PATH") {
        path.push(":");
        path.push(inherited);
    }
    Ok([
        crab_test(&package, &path, "first")?,
        crab_test(&package, &path, "second")?,
    ])
}

fn runs() -> io::Result<&'static [Output; 2]> {
    RUNS.as_ref()
        .map_err(|error| io::Error::other(error.to_string()))
}

fn assert_tests_passed(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stdout}{stderr}");
    for line in [
        "test tests::greets ... ok",
        "test src/lib.rs - S (line 1) ... ok",
    ] {
        assert!(stdout.contains(line), "{line}: {stdout}{stderr}");
    }
}

fn check_doctests_run_the_pinned_rustdoc() -> io::Result<()> {
    let [first, _] = runs()?;
    assert_tests_passed(first);
    Ok(())
}

fn check_fresh_units_resolve_from_a_second_target_directory() -> io::Result<()> {
    let [_, second] = runs()?;
    assert_tests_passed(second);
    Ok(())
}

#[test]
fn doctests_run_the_pinned_rustdoc() -> io::Result<()> {
    check_doctests_run_the_pinned_rustdoc()
}

#[test]
fn fresh_units_resolve_from_a_second_target_directory() -> io::Result<()> {
    check_fresh_units_resolve_from_a_second_target_directory()
}
