//! One unpacked corpus crate and the environment of its test executables
//! (Cargo compatibility rule 4).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::output::{Build, Executable};
use crate::cargo_compat;
use crate::failure::{Failure, read};

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Metadata {
    name: String,
    version: String,
    authors: Vec<String>,
    description: String,
    homepage: String,
    repository: String,
    license: String,
    license_file: String,
    rust_version: String,
    readme: Option<toml::Value>,
}

#[derive(Debug, Deserialize)]
struct Declared {
    name: Option<String>,
    harness: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    package: Metadata,
    lib: Option<Declared>,
    #[serde(default)]
    bin: Vec<Declared>,
    #[serde(default)]
    test: Vec<Declared>,
    #[serde(default)]
    example: Vec<Declared>,
    #[serde(default)]
    bench: Vec<Declared>,
}

#[derive(Debug)]
pub(super) struct Package {
    pub(super) root: PathBuf,
    manifest: Manifest,
}

impl Package {
    pub(super) fn open(root: PathBuf) -> Result<Package, Failure> {
        let path = root.join("Cargo.toml");
        let text = String::from_utf8(read(&path)?).map_err(|error| Failure::at(&path, error))?;
        let manifest = toml::from_str(&text).map_err(|error| Failure::at(&path, error))?;
        let configured = [".cargo/config", ".cargo/config.toml"]
            .iter()
            .any(|name| root.join(name).exists());
        if configured {
            return Err(Failure::at(&root, "a crate configuration is not supported"));
        }
        Ok(Package { root, manifest })
    }

    /// The `(table, target name)` pairs that declare `harness = false`.
    pub(super) fn own_harnesses(&self) -> BTreeSet<(&'static str, String)> {
        let manifest = &self.manifest;
        let library = manifest.package.name.replace('-', "_");
        let tables = [
            ("bin", &manifest.bin),
            ("test", &manifest.test),
            ("example", &manifest.example),
            ("bench", &manifest.bench),
        ];
        let listed = tables
            .into_iter()
            .flat_map(|(table, targets)| targets.iter().map(move |target| (table, target)));
        listed
            .chain(manifest.lib.iter().map(|target| ("lib", target)))
            .filter(|(_, target)| target.harness == Some(false))
            .map(|(table, target)| {
                (
                    table,
                    target.name.clone().unwrap_or_else(|| library.clone()),
                )
            })
            .collect()
    }

    fn metadata_env(&self) -> Vec<(String, String)> {
        let package = &self.manifest.package;
        let (core, pre) = version_parts(&package.version);
        let mut numbers = core.split('.').map(str::to_owned);
        let mut number = || numbers.next().unwrap_or_default();
        let readme = package
            .readme
            .as_ref()
            .and_then(toml::Value::as_str)
            .unwrap_or_default();
        [
            ("VERSION", package.version.clone()),
            ("VERSION_MAJOR", number()),
            ("VERSION_MINOR", number()),
            ("VERSION_PATCH", number()),
            ("VERSION_PRE", pre.to_owned()),
            ("AUTHORS", package.authors.join(":")),
            ("NAME", package.name.clone()),
            ("DESCRIPTION", package.description.clone()),
            ("HOMEPAGE", package.homepage.clone()),
            ("REPOSITORY", package.repository.clone()),
            ("LICENSE", package.license.clone()),
            ("LICENSE_FILE", package.license_file.clone()),
            ("RUST_VERSION", package.rust_version.clone()),
            ("README", readme.to_owned()),
        ]
        .into_iter()
        .map(|(name, value)| (format!("CARGO_PKG_{name}"), value))
        .collect()
    }

    /// The variables that `executable` gets on top of the inherited ones.
    pub(super) fn test_env(&self, build: &Build, executable: &Executable) -> Vec<(String, String)> {
        let mut env = self.metadata_env();
        let manifest = self.root.join("Cargo.toml");
        env.push((
            "CARGO_MANIFEST_DIR".to_owned(),
            self.root.display().to_string(),
        ));
        env.push((
            "CARGO_MANIFEST_PATH".to_owned(),
            manifest.display().to_string(),
        ));
        let own = |id: &str| id == executable.package_id;
        let scripts = build
            .scripts
            .iter()
            .filter(|script| own(&script.package_id));
        let printed = scripts.flat_map(|script| script.env.iter());
        env.extend(printed.filter(|(name, _)| name != "OUT_DIR").cloned());
        if matches!(executable.target.table(), "test" | "bench") {
            env.extend(binary_env(build, &executable.package_id));
        }
        env
    }
}

/// `CARGO_BIN_EXE_<name>` for each binary of the package `id`.
fn binary_env<'a>(build: &'a Build, id: &'a str) -> impl Iterator<Item = (String, String)> + 'a {
    build
        .executables
        .iter()
        .filter(move |other| other.package_id == id && !other.test && other.target.table() == "bin")
        .map(|binary| {
            (
                format!("CARGO_BIN_EXE_{}", binary.target.name),
                binary.path.clone(),
            )
        })
}

fn version_parts(version: &str) -> (&str, &str) {
    let release = version
        .split_once('+')
        .map_or(version, |(release, _)| release);
    release.split_once('-').unwrap_or((release, ""))
}

/// The library search path of pinned Cargo for the test executables.
pub(super) fn library_path(
    build: &Build,
    target: &Path,
    pin_libraries: &Path,
    inherited: Option<&OsStr>,
) -> Result<Vec<PathBuf>, Failure> {
    let artifact_root = target.join("debug");
    let native = build
        .scripts
        .iter()
        .flat_map(|script| &script.linked_paths)
        .map(PathBuf::from);
    let dependencies = cargo_compat::dependency_outputs(&artifact_root, &build.dylib_files)?;
    Ok(cargo_compat::search_paths(
        native,
        &artifact_root,
        &dependencies,
        pin_libraries,
        inherited,
        platform::artifact::dynamic_library_fallback_dirs(),
    ))
}
