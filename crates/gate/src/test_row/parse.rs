//! Cargo JSON stream validation for test-row.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;

use crate::failure::Failure;
use sonic_rs::{JsonContainerTrait, JsonValueTrait};

#[derive(Debug)]
pub(super) struct Executable {
    pub(super) path: PathBuf,
    pub(super) manifest: PathBuf,
    pub(super) kinds: Vec<String>,
    pub(super) script_env: Vec<(String, String)>,
    pub(super) bins: Vec<(String, Option<PathBuf>)>,
    /// `linked_paths` of every build script.
    pub(super) native: BTreeSet<PathBuf>,
    /// Reported files of Rust `dylib` units.
    pub(super) dylib_files: BTreeSet<PathBuf>,
    /// The test environment, filled by `environment::apply`.
    pub(super) env: Vec<(String, OsString)>,
}

impl Executable {
    pub(super) fn manifest_dir(&self) -> PathBuf {
        self.manifest
            .parent()
            .map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf)
    }

    pub(super) fn bin_env(&self) -> Vec<(String, String)> {
        if !self
            .kinds
            .iter()
            .any(|kind| kind == "test" || kind == "bench")
        {
            return Vec::new();
        }
        self.bins
            .iter()
            .map(|(name, path)| {
                let value = match path {
                    Some(path) => path.display().to_string(),
                    None => format!("placeholder:{name}"),
                };
                (format!("CARGO_BIN_EXE_{name}"), value)
            })
            .collect()
    }
}

#[derive(Debug)]
struct Artifact {
    package: String,
    manifest: PathBuf,
    exe: Option<PathBuf>,
    name: String,
    kinds: Vec<String>,
    crate_types: Vec<String>,
    outputs: Vec<PathBuf>,
    selected: bool,
    test: bool,
}

pub(super) fn tool() -> Failure {
    Failure::tool("infrastructure")
}

type Object = sonic_rs::Object;

pub(super) fn parse_stream(input: &[u8]) -> Result<Vec<Executable>, Failure> {
    let mut artifacts = Vec::new();
    let mut scripts = Scripts::default();
    let mut finished = false;
    for line in input.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let value: sonic_rs::Value = sonic_rs::from_slice(line).map_err(|_| tool())?;
        finished |= absorb(&value, &mut artifacts, &mut scripts)?;
    }
    if !finished {
        return Err(tool());
    }
    select(&artifacts, &scripts)
}

/// What the `build-script-executed` messages report.
#[derive(Default)]
struct Scripts {
    env: BTreeMap<String, Vec<(String, String)>>,
    native: BTreeSet<PathBuf>,
}

fn absorb(
    value: &sonic_rs::Value,
    artifacts: &mut Vec<Artifact>,
    scripts: &mut Scripts,
) -> Result<bool, Failure> {
    let object = value.as_object().ok_or_else(tool)?;
    match text(object, "reason").ok_or_else(tool)? {
        "compiler-artifact" => {
            artifacts.push(artifact(object)?);
            Ok(false)
        }
        "build-script-executed" => {
            build_script(object, scripts)?;
            Ok(false)
        }
        "build-finished" => Ok(object
            .get(&"success")
            .and_then(sonic_rs::JsonValueTrait::as_bool)
            == Some(true)),
        _ => Ok(false),
    }
}

fn build_script(object: &Object, scripts: &mut Scripts) -> Result<(), Failure> {
    let package = text(object, "package_id").ok_or_else(tool)?;
    scripts.env.insert(package.to_owned(), script_env(object)?);
    scripts.native.extend(linked_paths(object)?);
    Ok(())
}

fn text<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.get(&key).and_then(|value| value.as_str())
}

fn child<'a>(object: &'a Object, key: &str) -> Result<&'a Object, Failure> {
    object
        .get(&key)
        .and_then(|value| value.as_object())
        .ok_or_else(tool)
}

fn artifact(object: &Object) -> Result<Artifact, Failure> {
    let target = child(object, "target")?;
    let exe = executable(object)?;
    let test = is_test_profile(object)?;
    let (package, manifest, name) = artifact_identity(object, target)?;
    Ok(Artifact {
        package,
        manifest,
        exe: exe.clone(),
        name,
        kinds: kinds(target)?,
        crate_types: strings(target, "crate_types")?,
        outputs: paths(object, "filenames")?,
        selected: test && exe.is_some(),
        test,
    })
}

fn artifact_identity(
    object: &Object,
    target: &Object,
) -> Result<(String, PathBuf, String), Failure> {
    let package = text(object, "package_id").ok_or_else(tool)?.to_owned();
    let manifest = PathBuf::from(text(object, "manifest_path").ok_or_else(tool)?);
    let name = text(target, "name").ok_or_else(tool)?.to_owned();
    Ok((package, manifest, name))
}

fn executable(object: &Object) -> Result<Option<PathBuf>, Failure> {
    let value = object.get(&"executable").ok_or_else(tool)?;
    match value.as_str() {
        Some(path) if !path.is_empty() => Ok(Some(PathBuf::from(path))),
        Some(_) => Ok(None),
        None if value.is_null() => Ok(None),
        None => Err(tool()),
    }
}

fn is_test_profile(object: &Object) -> Result<bool, Failure> {
    child(object, "profile")?
        .get(&"test")
        .and_then(sonic_rs::JsonValueTrait::as_bool)
        .ok_or_else(tool)
}

fn kinds(target: &Object) -> Result<Vec<String>, Failure> {
    let values = target
        .get(&"kind")
        .and_then(|kind| kind.as_array())
        .ok_or_else(tool)?;
    if values.is_empty() {
        return Err(tool());
    }
    values
        .iter()
        .map(|value| value.as_str().map(str::to_owned).ok_or_else(tool))
        .collect()
}

fn strings(object: &Object, key: &str) -> Result<Vec<String>, Failure> {
    let Some(values) = object.get(&key).and_then(|value| value.as_array()) else {
        return Ok(Vec::new());
    };
    values
        .iter()
        .map(|value| value.as_str().map(str::to_owned).ok_or_else(tool))
        .collect()
}

fn paths(object: &Object, key: &str) -> Result<Vec<PathBuf>, Failure> {
    strings(object, key).map(|paths| paths.into_iter().map(PathBuf::from).collect())
}

fn script_env(object: &Object) -> Result<Vec<(String, String)>, Failure> {
    let Some(env) = object.get(&"env") else {
        return Ok(Vec::new());
    };
    let mut pairs = Vec::new();
    for pair in env.as_array().ok_or_else(tool)? {
        let (name, value) = env_pair(pair)?;
        if name != "OUT_DIR" {
            pairs.push((name.to_owned(), value.to_owned()));
        }
    }
    Ok(pairs)
}

fn linked_paths(object: &Object) -> Result<Vec<PathBuf>, Failure> {
    let Some(paths) = object.get(&"linked_paths") else {
        return Ok(Vec::new());
    };
    paths
        .as_array()
        .ok_or_else(tool)?
        .iter()
        .map(|value| value.as_str().map(PathBuf::from).ok_or_else(tool))
        .collect()
}

fn env_pair(pair: &sonic_rs::Value) -> Result<(&str, &str), Failure> {
    let pair = pair.as_array().ok_or_else(tool)?;
    let [name, value] = &pair[..] else {
        return Err(tool());
    };
    Ok((
        name.as_str().ok_or_else(tool)?,
        value.as_str().ok_or_else(tool)?,
    ))
}

fn select(artifacts: &[Artifact], scripts: &Scripts) -> Result<Vec<Executable>, Failure> {
    let dylib_files: BTreeSet<PathBuf> = artifacts
        .iter()
        .filter(|artifact| artifact.crate_types.iter().any(|kind| kind == "dylib"))
        .flat_map(|artifact| artifact.outputs.iter().cloned())
        .collect();
    let mut built = Vec::new();
    for artifact in artifacts {
        if !artifact.selected {
            continue;
        }
        let Some(path) = &artifact.exe else {
            continue;
        };
        let bins = artifacts
            .iter()
            .filter(|other| other.package == artifact.package && !other.test)
            .filter(|other| other.kinds.iter().any(|kind| kind == "bin"))
            .map(|other| (other.name.clone(), other.exe.clone()))
            .collect();
        built.push(Executable {
            path: path.clone(),
            manifest: artifact.manifest.clone(),
            kinds: artifact.kinds.clone(),
            script_env: scripts
                .env
                .get(&artifact.package)
                .cloned()
                .unwrap_or_default(),
            bins,
            native: scripts.native.clone(),
            dylib_files: dylib_files.clone(),
            env: Vec::new(),
        });
    }
    if built.is_empty() {
        return Err(tool());
    }
    Ok(built)
}
