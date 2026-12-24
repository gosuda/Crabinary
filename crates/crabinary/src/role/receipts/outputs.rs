//! Argument facts, outputs and atomic file writes for role receipts.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::lane::{FrontLane, GenerationLane, LaneReason};
use receipt::receipt::{OutputFile, ProfileFacts};
use receipt::snapshot::{Saved, Snapshot};
use serde::Serialize;

use super::{RecordError, UnitContext, at};

#[derive(Serialize)]
struct IndexEntry<'a> {
    digest: Digest,
    manifest_dir: &'a str,
    package: &'a str,
    path: &'a str,
    target: &'a str,
    unit_key: String,
}

pub(super) fn flag_value(args: &[OsString], flag: &str) -> Option<OsString> {
    let attached = format!("{flag}=");
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == flag {
            return rest.next().cloned();
        }
        if let Some(value) = arg.to_str().and_then(|text| text.strip_prefix(&attached)) {
            return Some(OsString::from(value));
        }
    }
    None
}

pub(super) fn crate_name(args: &[OsString]) -> Option<String> {
    flag_value(args, "--crate-name")
        .and_then(|value| value.into_string().ok())
        .filter(|value| !value.is_empty())
}

pub(super) fn should_record(args: &[OsString]) -> bool {
    let skipped = args.iter().any(|arg| {
        arg == "-vV"
            || arg == "-V"
            || arg == "--version"
            || arg == "--print"
            || arg
                .to_str()
                .is_some_and(|text| text.starts_with("--print="))
    });
    !skipped && crate_name(args).is_some_and(|name| name != "___")
}

fn profile_name() -> String {
    std::env::var("CRABINARY_PROFILE").unwrap_or_else(|_| "dev".to_owned())
}

fn codegen_attached<'a>(text: &'a str, joined: &str) -> Option<&'a str> {
    for prefix in ["-C", "--codegen"] {
        if let Some(value) = text.strip_prefix(prefix)
            && let Some(value) = value.strip_prefix(joined)
        {
            return Some(value);
        }
    }
    None
}

fn codegen_value(args: &[OsString], key: &str, default: &str) -> String {
    let joined = format!("{key}=");
    let mut result = default.to_owned();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if let Some(value) = codegen_attached(text, &joined) {
            value.clone_into(&mut result);
        } else if matches!(text, "-C" | "--codegen")
            && let Some(value) = rest.next().and_then(|value| value.to_str())
            && let Some(value) = value.strip_prefix(&joined)
        {
            value.clone_into(&mut result);
        }
    }
    result
}

fn absolute(path: &Path, cwd: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

pub(super) fn source_snapshot(
    args: &[OsString],
    cwd: &Path,
) -> Result<Option<Snapshot<Saved>>, RecordError> {
    for arg in args {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text.starts_with('-')
            || !Path::new(text)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
        {
            continue;
        }
        let path = absolute(Path::new(text), cwd);
        match fs::read(&path) {
            Ok(bytes) => {
                return Ok(Some(Snapshot::new(
                    path.to_string_lossy().into_owned(),
                    Digest::of(&bytes),
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(at(&path)),
        }
    }
    Ok(None)
}

fn regular_files(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(directory)?
        .flatten()
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            file_type.is_file().then(|| entry.path())
        })
        .collect();
    paths.sort_unstable();
    Ok(paths)
}

fn is_unit_output(file: &str, name: &str, lib_prefix: &str) -> bool {
    file.starts_with(name) || file.starts_with(lib_prefix)
}

fn out_dir_outputs(args: &[OsString], cwd: &Path, name: &str) -> Result<Vec<PathBuf>, RecordError> {
    let Some(out_dir) = flag_value(args, "--out-dir") else {
        return Ok(Vec::new());
    };
    let directory = absolute(Path::new(&out_dir), cwd);
    let lib_prefix = format!("lib{name}");
    let files = regular_files(&directory).map_err(|_| at(&directory))?;
    Ok(files
        .into_iter()
        .filter(|path| {
            path.file_name()
                .map(|file| file.to_string_lossy().into_owned())
                .is_some_and(|file| {
                    is_unit_output(&file, name, &lib_prefix) && !file.ends_with(".rcgu.o")
                })
        })
        .collect())
}

fn output_files(args: &[OsString], cwd: &Path) -> Result<Vec<PathBuf>, RecordError> {
    let name = crate_name(args).unwrap_or_default();
    let mut outputs: BTreeSet<PathBuf> = out_dir_outputs(args, cwd, &name)?.into_iter().collect();
    if let Some(out) = flag_value(args, "-o") {
        let path = absolute(Path::new(&out), cwd);
        if path.metadata().is_ok_and(|meta| meta.is_file()) {
            outputs.insert(path);
        }
    }
    Ok(outputs.into_iter().collect())
}

pub(super) fn target_dir(receipts: &Path, cwd: &Path) -> PathBuf {
    absolute(receipts, cwd)
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| cwd.to_path_buf(), Path::to_path_buf)
}

pub(super) fn relative_output(path: &Path, target: &Path) -> String {
    path.strip_prefix(target)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

pub(super) fn output_files_with_digest(
    args: &[OsString],
    cwd: &Path,
    target: &Path,
) -> Result<Vec<(PathBuf, OutputFile)>, RecordError> {
    let mut outputs = Vec::new();
    for path in output_files(args, cwd)? {
        let bytes = fs::read(&path).map_err(|_| at(&path))?;
        let digest = Digest::of(&bytes);
        outputs.push((
            path.clone(),
            OutputFile::new(relative_output(&path, target), digest),
        ));
    }
    Ok(outputs)
}

pub(super) fn profile_facts(args: &[OsString]) -> ProfileFacts {
    let opt_level = codegen_value(args, "opt-level", "0");
    let debuginfo = codegen_value(args, "debuginfo", "0");
    let test = args.iter().any(|arg| arg == "--test");
    ProfileFacts::new(profile_name(), opt_level, debuginfo, test)
}

pub(super) fn package_identity(receipts: &Path) -> Result<String, RecordError> {
    let name = std::env::var("CARGO_PKG_NAME").map_err(|_| at(receipts))?;
    let version = std::env::var("CARGO_PKG_VERSION").map_err(|_| at(receipts))?;
    Ok(format!("{name}@{version}"))
}

pub(super) fn manifest_dir(receipts: &Path) -> Result<String, RecordError> {
    std::env::var("CARGO_MANIFEST_DIR").map_err(|_| at(receipts))
}

pub(super) fn lane_parts(
    lane: u8,
    receipts: &Path,
    capability: Option<&Capability>,
) -> Result<(FrontLane, GenerationLane), RecordError> {
    let front_reason = LaneReason::new("reference-front").ok_or_else(|| at(receipts))?;
    let front = FrontLane::ReferenceFront {
        reason: front_reason,
    };
    if lane == 0 {
        return Ok((front, GenerationLane::ProductCode));
    }
    let reason = LaneReason::new("reference").ok_or_else(|| at(receipts))?;
    let capability = capability.cloned().or_else(|| {
        std::env::var("CRABINARY_RESTART")
            .ok()
            .and_then(|text| text.parse::<Capability>().ok())
    });
    Ok((front, GenerationLane::ReferenceCode { reason, capability }))
}

fn sysroot_lib_dir() -> Option<PathBuf> {
    let rustup = std::env::var_os("RUSTUP_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".rustup"))
        })?;
    Some(
        rustup
            .join("toolchains")
            .join("1.100.1-x86_64-unknown-linux-gnu")
            .join("lib/rustlib/x86_64-unknown-linux-gnu/lib"),
    )
}

pub(super) fn stdlib_rlibs() -> Vec<String> {
    let Some(dir) = sysroot_lib_dir() else {
        return Vec::new();
    };
    let Ok(files) = regular_files(&dir) else {
        return Vec::new();
    };
    files
        .into_iter()
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rlib"))
        })
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

fn linker_arg(text: &str) -> Option<String> {
    if let Some(linker) = text.strip_prefix("-fuse-ld=") {
        return Some(linker.to_owned());
    }
    let value = text
        .strip_prefix("-C")
        .or_else(|| text.strip_prefix("--codegen"))?;
    let value = value.trim_start();
    let value = value.strip_prefix('=').unwrap_or(value).trim_start();
    if let Some(linker) = value.strip_prefix("linker=") {
        return Some(linker.to_owned());
    }
    value
        .strip_prefix("link-arg=")?
        .strip_prefix("-fuse-ld=")
        .map(str::to_owned)
}

pub(super) fn linker_of(args: &[OsString]) -> String {
    let mut linker = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if matches!(text, "-C" | "--codegen") {
            linker = rest
                .next()
                .and_then(|value| value.to_str())
                .and_then(|value| linker_arg(&format!("-C{value}")).or_else(|| linker_arg(value)))
                .or(linker);
            continue;
        }
        if let Some(found) = linker_arg(text) {
            linker = Some(found);
        }
    }
    linker.unwrap_or_else(|| "cc".to_owned())
}

pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), RecordError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| at(parent))?;
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        return Err(at(path));
    }
    Ok(())
}

pub(super) fn output_identity(path: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::symlink_metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

pub(super) fn write_index(
    context: &UnitContext<'_>,
    outputs: &[(PathBuf, OutputFile)],
) -> Result<(), RecordError> {
    let UnitContext {
        receipts,
        target_dir,
        package,
        manifest_dir,
        crate_name,
        unit_key,
        ..
    } = context;
    let directory = receipts.join("outputs");
    fs::create_dir_all(&directory).map_err(|_| at(&directory))?;
    for (absolute, output) in outputs {
        let relative = relative_output(absolute, target_dir);
        let (dev, ino) = output_identity(absolute).map_err(|_| at(absolute))?;
        let entry = IndexEntry {
            digest: output.digest(),
            manifest_dir,
            package,
            path: &relative,
            target: crate_name,
            unit_key: unit_key.digest().to_hex(),
        };
        let bytes = canonical::to_vec(&entry).map_err(|_| at(&directory))?;
        write_atomic(&directory.join(format!("{dev}-{ino}")), &bytes)?;
    }
    Ok(())
}

pub(super) fn arg_bytes(args: &[OsString]) -> Vec<Vec<u8>> {
    args.iter()
        .map(|arg| arg.as_os_str().as_bytes().to_vec())
        .collect()
}
