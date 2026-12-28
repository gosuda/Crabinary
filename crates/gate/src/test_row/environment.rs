//! The test environment of Cargo compatibility rule 4: what pinned Cargo
//! adds when it runs a test executable.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use sonic_rs::{JsonContainerTrait, JsonValueTrait};

use super::parse::{Executable, tool};
use crate::cargo_compat;
use crate::failure::Failure;

/// `CARGO_PKG_*` variables taken from a string field of `cargo metadata`.
const PACKAGE_FIELDS: [(&str, &str); 8] = [
    ("CARGO_PKG_DESCRIPTION", "description"),
    ("CARGO_PKG_HOMEPAGE", "homepage"),
    ("CARGO_PKG_LICENSE", "license"),
    ("CARGO_PKG_LICENSE_FILE", "license_file"),
    ("CARGO_PKG_README", "readme"),
    ("CARGO_PKG_REPOSITORY", "repository"),
    ("CARGO_PKG_RUST_VERSION", "rust_version"),
    ("CARGO_PKG_NAME", "name"),
];

type Variables = Vec<(String, OsString)>;

struct PackageData {
    variables: Variables,
    target: PathBuf,
}

/// Fills the `env` of each executable.
pub(super) fn apply(executables: &mut [Executable]) -> Result<(), Failure> {
    let sysroot = sysroot()?;
    let cargo = platform::artifact::toolchain_executable(&sysroot, "cargo");
    let config = config_env()?;
    let mut packages = BTreeMap::new();
    for exe in executables {
        if !packages.contains_key(&exe.manifest) {
            read_packages(&cargo, &exe.manifest, &mut packages)?;
        }
        let package = packages.get(&exe.manifest).ok_or_else(tool)?;
        let mut env = vec![(
            platform::artifact::DYNAMIC_LIBRARY_PATH_VARIABLE.to_owned(),
            search_path(exe, &sysroot, &package.target)?,
        )];
        env.extend(exe.script_env.iter().map(|(k, v)| (k.clone(), v.into())));
        env.push(("CARGO".to_owned(), cargo.clone().into()));
        env.push(("CARGO_MANIFEST_DIR".to_owned(), exe.manifest_dir().into()));
        env.push((
            "CARGO_MANIFEST_PATH".to_owned(),
            exe.manifest.clone().into(),
        ));
        env.extend(package.variables.iter().cloned());
        apply_config(&config, &mut env);
        exe.env = env;
    }
    Ok(())
}

fn stdout_of(command: &mut Command) -> Result<Vec<u8>, Failure> {
    let output = command.output().map_err(|_| tool())?;
    if !output.status.success() {
        return Err(tool());
    }
    Ok(output.stdout)
}

fn sysroot() -> Result<PathBuf, Failure> {
    let output = stdout_of(Command::new("rustc").args(["--print", "sysroot"]))?;
    let text = String::from_utf8(output).map_err(|_| tool())?;
    Ok(PathBuf::from(text.trim_end()))
}

/// The dynamic-library search path that pinned Cargo gives the executable.
pub(super) fn search_path(
    exe: &Executable,
    sysroot: &Path,
    target: &Path,
) -> Result<OsString, Failure> {
    let build_root = cargo_compat::artifact_root(&exe.path)?;
    let artifact_root = target.join("debug");
    let dependencies = cargo_compat::dependency_outputs(&build_root, &exe.dylib_files)?;
    let paths = cargo_compat::search_paths(
        exe.native.iter().cloned(),
        &artifact_root,
        &dependencies,
        &platform::artifact::target_library_dir(sysroot, receipt::grant::BOOTSTRAP_TARGET),
        std::env::var_os(platform::artifact::DYNAMIC_LIBRARY_PATH_VARIABLE).as_deref(),
        platform::artifact::dynamic_library_fallback_dirs(),
    );
    platform::artifact::dynamic_library_search_path(&paths)
        .map_err(|error| Failure::tool(format!("library path: {error}")))
}

fn target_directory(metadata: &sonic_rs::Object) -> Result<PathBuf, Failure> {
    metadata
        .get(&"target_directory")
        .and_then(|path| path.as_str())
        .map(PathBuf::from)
        .ok_or_else(tool)
}

fn read_packages(
    cargo: &Path,
    manifest: &Path,
    packages: &mut BTreeMap<PathBuf, PackageData>,
) -> Result<(), Failure> {
    let output = stdout_of(
        Command::new(cargo)
            .args(["metadata", "--format-version", "1", "--no-deps"])
            .args(["--locked", "--offline", "--manifest-path"])
            .arg(manifest),
    )?;
    let value: sonic_rs::Value = sonic_rs::from_slice(&output).map_err(|_| tool())?;
    let metadata = value.as_object().ok_or_else(tool)?;
    let target = target_directory(metadata)?;
    let list = metadata
        .get(&"packages")
        .and_then(|list| list.as_array())
        .ok_or_else(tool)?;
    for package in list {
        insert_package(package, &target, packages)?;
    }
    Ok(())
}

fn insert_package(
    package: &sonic_rs::Value,
    target: &Path,
    packages: &mut BTreeMap<PathBuf, PackageData>,
) -> Result<(), Failure> {
    let object = package.as_object().ok_or_else(tool)?;
    let path = object
        .get(&"manifest_path")
        .and_then(|path| path.as_str())
        .ok_or_else(tool)?;
    packages.insert(
        PathBuf::from(path),
        PackageData {
            variables: package_env(object)?,
            target: target.to_path_buf(),
        },
    );
    Ok(())
}

fn package_env(package: &sonic_rs::Object) -> Result<Variables, Failure> {
    let text = |key: &str| package.get(&key).and_then(|value| value.as_str());
    let version = text("version").ok_or_else(tool)?;
    let release = version.split_once('+').map_or(version, |(head, _)| head);
    let (core, pre) = release.split_once('-').unwrap_or((release, ""));
    let mut numbers = core.split('.');
    let mut env: Variables = vec![
        ("CARGO_PKG_VERSION".to_owned(), version.into()),
        ("CARGO_PKG_VERSION_PRE".to_owned(), pre.into()),
    ];
    for part in ["MAJOR", "MINOR", "PATCH"] {
        let number = numbers.next().ok_or_else(tool)?;
        env.push((format!("CARGO_PKG_VERSION_{part}"), number.into()));
    }
    let authors: Vec<&str> = package
        .get(&"authors")
        .and_then(|list| list.as_array())
        .ok_or_else(tool)?
        .iter()
        .filter_map(|author| author.as_str())
        .collect();
    env.push(("CARGO_PKG_AUTHORS".to_owned(), authors.join(":").into()));
    env.extend(
        PACKAGE_FIELDS
            .iter()
            .map(|(name, key)| ((*name).to_owned(), text(key).unwrap_or_default().into())),
    );
    Ok(env)
}

/// One `[env]` entry of the Cargo configuration.
struct Setting {
    name: String,
    value: OsString,
    force: bool,
}

/// The `[env]` tables that apply to the working directory, nearest first.
fn config_env() -> Result<Vec<Setting>, Failure> {
    let cwd = platform::process::working_directory().map_err(|_| tool())?;
    let home = platform::artifact::cargo_home().ok();
    let files = cwd
        .ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(home)
        .map(|dir| dir.join("config.toml"));
    let mut seen = BTreeSet::new();
    let mut settings = Vec::new();
    for file in files {
        keep_unseen(file_env(&file)?, &mut seen, &mut settings);
    }
    Ok(settings)
}

fn keep_unseen(found: Vec<Setting>, seen: &mut BTreeSet<String>, settings: &mut Vec<Setting>) {
    settings.extend(
        found
            .into_iter()
            .filter(|setting| seen.insert(setting.name.clone())),
    );
}

fn file_env(file: &Path) -> Result<Vec<Setting>, Failure> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Failure::at(file, error)),
    };
    let table: toml::Table = toml::from_str(&text).map_err(|_| tool())?;
    let Some(env) = table.get("env").and_then(toml::Value::as_table) else {
        return Ok(Vec::new());
    };
    let base = file.parent().and_then(Path::parent).ok_or_else(tool)?;
    env.iter()
        .map(|(name, value)| setting(name, value, base).ok_or_else(tool))
        .collect()
}

fn setting(name: &str, value: &toml::Value, base: &Path) -> Option<Setting> {
    let flag = |key| value.get(key).and_then(toml::Value::as_bool) == Some(true);
    let text = value
        .as_str()
        .or_else(|| value.get("value").and_then(toml::Value::as_str))?;
    Some(Setting {
        name: name.to_owned(),
        value: if flag("relative") {
            base.join(text).into()
        } else {
            text.into()
        },
        force: flag("force"),
    })
}

/// Never replaces a variable that Cargo set. `force` only beats the inherited
/// environment.
fn apply_config(config: &[Setting], env: &mut Variables) {
    for setting in config {
        let set_by_cargo = env.iter().any(|(name, _)| *name == setting.name);
        let inherited = std::env::var_os(&setting.name).is_some();
        if !set_by_cargo && (setting.force || !inherited) {
            env.push((setting.name.clone(), setting.value.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_env_respects_force_and_relative() {
        check_precedence();
    }

    fn check_precedence() {
        let scratch = crate::fixture::Scratch::new();
        scratch.write(".cargo/config.toml", "[env]\nFORCED = { value = \"config\", force = true }\nPATH = { value = \"config\", force = true }\nHOME = \"config\"\nDIR = { value = \"sub\", relative = true }\n");
        let settings = file_env(&scratch.path().join(".cargo/config.toml"))
            .ok()
            .unwrap_or_default();
        let mut env: Variables = vec![("FORCED".to_owned(), "own".into())];
        apply_config(&settings, &mut env);
        let last = |key: &str| {
            env.iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(last("FORCED"), Some("own".into()));
        assert_eq!(last("PATH"), Some("config".into()));
        assert_eq!(last("HOME"), None);
        assert_eq!(last("DIR"), Some(scratch.path().join("sub").into()));
    }
}
