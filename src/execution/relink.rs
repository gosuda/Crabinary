use super::stored::digest;
use super::{CrabinaryError, Result, inputs, invalid, io, text};
use crate::adapter::{ArtifactKind, SnapshotHash};
use crate::wire::{WireReader, WireWriter};
use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
use std::env;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::symlink;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const DEFAULT_LINKER: &str = "cc";
const LINKER_FILE: &str = "linker";
const ABSOLUTE_LINKER_SHIM: &str = "crabinary-linker";

fn linker_info(linker_record: &[u8]) -> Result<(&Path, &Path)> {
    let mut reader = WireReader::new(linker_record);
    let program = Path::new(reader.read_str()?);
    let build_dir = Path::new(reader.read_str()?);
    reader.finish()?;
    Ok((program, build_dir))
}

pub(super) fn capture_env(build_dir: &Path, dir: &Path, args: &[String]) -> Result<String> {
    let linker = linker_of(args);
    let program = resolve_program(linker)?;
    let mut linker_record = Vec::new();
    let mut writer = WireWriter::new(&mut linker_record);
    writer.write_str(text(&program)?)?;
    writer.write_str(text(build_dir)?)?;
    fs::write(dir.join(LINKER_FILE), linker_record).map_err(io)?;
    shim(dir, DEFAULT_LINKER)?;
    if linker != DEFAULT_LINKER {
        script_shim(dir, shim_name(linker))?;
    }
    Ok(format!(
        "{}:{}",
        text(dir)?,
        env::var("PATH").map_err(|_| invalid("PATH not set"))?
    ))
}

pub(super) fn compile_args(args: &[String]) -> Vec<String> {
    let mut after_codegen = false;
    args.iter()
        .map(|arg| {
            let rewritten = rewrite_linker(arg, after_codegen);
            after_codegen = arg == "-C" || arg == "--codegen";
            rewritten
        })
        .collect()
}

fn rewrite_linker(arg: &str, after_codegen: bool) -> String {
    let prefixes: &[&str] = if after_codegen {
        &["linker="]
    } else {
        &["-Clinker=", "--codegen=linker="]
    };
    prefixes
        .iter()
        .find(|prefix| {
            arg.strip_prefix(**prefix)
                .is_some_and(|value| value.contains('/'))
        })
        .map_or_else(
            || arg.to_owned(),
            |prefix| format!("{prefix}{ABSOLUTE_LINKER_SHIM}"),
        )
}

fn shim_name(linker: &str) -> &str {
    if linker.contains('/') {
        ABSOLUTE_LINKER_SHIM
    } else {
        linker
    }
}

fn shim(dir: &Path, name: &str) -> Result<()> {
    let path = dir.join(name);
    if path.is_symlink() {
        fs::remove_file(&path).map_err(io)?;
    }
    symlink(inputs::binary(false)?, path).map_err(io)
}

fn script_shim(dir: &Path, name: &str) -> Result<()> {
    let path = dir.join(name);
    if path.symlink_metadata().is_ok() {
        fs::remove_file(&path).map_err(io)?;
    }
    let cc = text(&dir.join(DEFAULT_LINKER))?.replace('\'', r"'\''");
    fs::write(&path, format!("#!/bin/sh\nexec '{cc}' \"$@\"\n")).map_err(io)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).map_err(io)
}

fn linker_of(args: &[String]) -> &str {
    let mut linker = DEFAULT_LINKER;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let option = if arg == "-C" || arg == "--codegen" {
            iter.next().map(String::as_str)
        } else {
            arg.strip_prefix("--codegen=")
                .or_else(|| arg.strip_prefix("-C"))
        };
        if let Some(option) = option
            && let Some(name) = option.strip_prefix("linker=")
        {
            linker = name;
        }
    }
    linker
}

fn resolve_program(name: &str) -> Result<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(invalid(format!("linker {name} not found")))
        };
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(invalid(format!("linker {name} not found on PATH")))
}

fn direct_input(arg: &str) -> Option<&Path> {
    let value = match arg.strip_prefix("-Wl,") {
        Some(value) if value.contains(',') => return None,
        Some(value) => value,
        None => arg,
    };
    (!value.starts_with(['-', '@'])).then(|| Path::new(value))
}

fn standalone_object(path: &Path) -> Option<fs::File> {
    if path.extension().is_none_or(|ext| ext != "o") {
        return None;
    }
    if !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)
        .ok()?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let mut header = [0; 18];
    file.read_exact(&mut header).ok()?;
    if !header.starts_with(b"\x7fELF\x02\x01") || header[16..] != 1_u16.to_le_bytes() {
        return None;
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    Some(file)
}

fn codegen_option(arg: &str) -> &str {
    arg.strip_prefix("--codegen=")
        .or_else(|| arg.strip_prefix("-C"))
        .unwrap_or(arg)
}

fn reusable_args(args: &[String]) -> bool {
    args.iter().all(|arg| {
        let option = codegen_option(arg);
        if let Some(value) = link_arg_value(option) {
            return direct_input(value).is_some_and(|path| standalone_object(path).is_some());
        }
        !option.starts_with("link-args=")
            && !option.starts_with("link_args=")
            && !option.starts_with("linker=")
            && !arg.starts_with("-l")
            && (!arg.starts_with("-L") || arg.starts_with("-Ldependency="))
    })
}

#[derive(Clone, Copy)]
pub(super) enum NativeFingerprint {
    Proven(SnapshotHash),
    Unprovable,
}

fn link_arg_value(option: &str) -> Option<&str> {
    option
        .strip_prefix("link-arg=")
        .or_else(|| option.strip_prefix("link_arg="))
}

fn unprovable_control(arg: &str, option: &str) -> bool {
    option.starts_with("link-args=")
        || option.starts_with("link_args=")
        || option.starts_with("linker=")
        || arg.starts_with("-l")
        || (arg.starts_with("-L") && !arg.starts_with("-Ldependency="))
        || arg.starts_with("-B")
        || arg.starts_with("-Wl,")
        || arg.starts_with('@')
}

pub(super) fn has_native_control(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let option = codegen_option(arg);
        link_arg_value(option).is_some() || unprovable_control(arg, option)
    })
}

pub(super) fn native_fingerprint(args: &[String]) -> Option<NativeFingerprint> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"crabinary-native-link-objects-v1");
    let mut present = false;
    for arg in args {
        let option = codegen_option(arg);
        if let Some(value) = link_arg_value(option) {
            present = true;
            let Some(path) = direct_input(value).filter(|path| path.is_absolute()) else {
                return Some(NativeFingerprint::Unprovable);
            };
            let file_digest = {
                let Some(file) = standalone_object(path) else {
                    return Some(NativeFingerprint::Unprovable);
                };
                let mut file_hasher = blake3::Hasher::new();
                if file_hasher.update_reader(&file).is_err() {
                    return Some(NativeFingerprint::Unprovable);
                }
                SnapshotHash::from_bytes(*file_hasher.finalize().as_bytes())
            };
            let bytes = path.as_os_str().as_encoded_bytes();
            hasher
                .update(&bytes.len().to_le_bytes())
                .update(bytes)
                .update(file_digest.as_bytes());
        } else if unprovable_control(arg, option) {
            return Some(NativeFingerprint::Unprovable);
        }
    }
    if !present {
        return None;
    }
    Some(NativeFingerprint::Proven(SnapshotHash::from_bytes(
        *hasher.finalize().as_bytes(),
    )))
}

fn unit_object(path: &Path, dir: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "o")
        && path.strip_prefix(dir).is_ok_and(|relative| {
            relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        })
}

fn rustc_symbols(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    path.file_name().is_some_and(|name| name == "symbols.o")
        && parent.parent() == Some(env::temp_dir().as_path())
        && parent
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"rustc"))
}

/// Records the exact Rust driver argument order and pins temporary link inputs before rustc removes them.
///
/// # Errors
/// Fails on an unreadable object, a malformed link request or a linker launch error.
pub fn capture_link(record: &Path) -> Result<i32> {
    let dir = record
        .parent()
        .ok_or_else(|| invalid("missing link record directory"))?;
    let linker_record = fs::read(dir.join(LINKER_FILE)).map_err(io)?;
    let (program, _) = linker_info(&linker_record)?;
    let mut args = env::args().skip(1);
    let mut buf = Vec::new();
    let mut writer = WireWriter::new(&mut buf);
    let mut index = 0;
    let mut output = None;
    while let Some(arg) = args.next() {
        if arg == "-o" {
            output = args.next();
            continue;
        }
        let path = Path::new(&arg);
        if unit_object(path, dir) || (index == 0 && rustc_symbols(path)) {
            let object = dir.join(format!("link-{index}.o"));
            index += 1;
            fs::copy(path, &object).map_err(io)?;
            writer.write_str(text(&object)?)?;
        } else if let Some(input) = direct_input(&arg)
            && input.is_relative()
            && input.is_file()
        {
            let absolute = std::path::absolute(input).map_err(io)?;
            let prefix = if arg.starts_with("-Wl,") { "-Wl," } else { "" };
            writer.write_str(&format!("{prefix}{}", text(&absolute)?))?;
        } else {
            writer.write_str(&arg)?;
        }
    }
    let output = output.ok_or_else(|| invalid("missing linker output"))?;
    fs::write(record, &buf).map_err(io)?;
    let inputs = LinkInputs::read(&buf, program)?;
    let start = Instant::now();
    let (code, cpu) = link(&buf, Path::new(&output), program, dir)?;
    let elapsed = start.elapsed();
    if code == 0 {
        let mut times = Vec::with_capacity(16);
        let mut writer = WireWriter::new(&mut times);
        for time in [cpu, elapsed] {
            writer.write_u64(
                u64::try_from(time.as_nanos()).map_err(|_| invalid("link duration overflow"))?,
            );
        }
        fs::write(dir.join(".link-times"), times).map_err(io)?;
        fs::write(dir.join(".link-input"), inputs.hash.as_bytes()).map_err(io)?;
    }
    Ok(code)
}

fn link(bytes: &[u8], out: &Path, program: &Path, shim_dir: &Path) -> Result<(i32, Duration)> {
    let mut command = Command::new(program);
    super::policy::AdmittedPolicy::isolate_child_environment(&mut command);
    let mut reader = WireReader::new(bytes);
    while !reader.is_empty() {
        command.arg(reader.read_str()?);
    }
    if let Some(path) = env::var_os("PATH") {
        let kept = env::split_paths(&path).filter(|entry| entry != shim_dir);
        command.env(
            "PATH",
            env::join_paths(kept).map_err(|error| invalid(error.to_string()))?,
        );
    }
    let mut child = command
        .arg("-o")
        .arg(out)
        .env_remove("CRABINARY_LINK_RECORD")
        .stdout(std::io::stderr())
        .spawn()
        .map_err(io)?;
    let cpu = rustix::io::retry_on_intr(|| {
        waitid(
            WaitId::Pid(Pid::from_child(&child)),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        )
    })
    .map_err(|error| io(error.into()))
    .and_then(|_| super::dag::child_cpu_time(child.id()));
    let status = child.wait().map_err(io)?;
    Ok((status.code().unwrap_or(101), cpu?))
}

pub(super) fn artifacts(dir: &Path, files: &mut Vec<(ArtifactKind, PathBuf)>) -> Result<()> {
    let record = dir.join("link");
    let data = fs::read(&record)
        .map_err(|e| CrabinaryError::io_path("capture native link", &record, e))?;
    let mut reader = WireReader::new(&data);
    while !reader.is_empty() {
        let path = Path::new(reader.read_str()?);
        if path.parent() == Some(dir) && path.extension().is_some_and(|e| e == "o") {
            files.push((ArtifactKind::Object, path.to_owned()));
        }
    }
    files.push((ArtifactKind::Other, record));
    files.push((ArtifactKind::Other, dir.join(LINKER_FILE)));
    Ok(())
}

struct LinkInputs {
    paths: Vec<PathBuf>,
    hash: SnapshotHash,
    reusable: bool,
}

impl LinkInputs {
    fn read(record: &[u8], program: &Path) -> Result<Self> {
        let mut reader = WireReader::new(record);
        let mut hash = blake3::Hasher::new();
        hash.update(record)
            .update(program.as_os_str().as_encoded_bytes())
            .update(digest(program)?.as_bytes());
        let mut paths = Vec::new();
        let mut reusable = true;
        while !reader.is_empty() {
            let arg = reader.read_str()?;
            if matches!(arg, "-L" | "-B") {
                reader.read_str()?;
                continue;
            }
            if arg.starts_with('@') || arg.starts_with("-Wl,@") {
                reusable = false;
            }
            if arg.starts_with("-l")
                && !matches!(
                    arg,
                    "-lgcc_s" | "-lutil" | "-lrt" | "-lpthread" | "-lm" | "-ldl" | "-lc"
                )
            {
                reusable = false;
            }
            let Some(path) = direct_input(arg) else {
                continue;
            };
            if path.is_absolute() && path.is_file() {
                hash.update(digest(path)?.as_bytes());
                paths.push(path.to_owned());
            } else {
                reusable = false;
            }
        }
        Ok(Self {
            paths,
            hash: SnapshotHash::from_bytes(*hash.finalize().as_bytes()),
            reusable,
        })
    }

    fn accepts(&self, args: &[String], exe: &Path, old: &[u8]) -> Result<bool> {
        Ok(self.reusable
            && reusable_args(args)
            && old[..32] == self.hash.as_bytes()[..]
            && exe.is_file()
            && old[32..64] == digest(exe)?.as_bytes()[..])
    }

    fn captured_times(&self, dir: &Path) -> Result<(Duration, Duration)> {
        let before = fs::read(dir.join(".link-input")).map_err(io)?;
        if before != self.hash.as_bytes()[..] {
            return Err(invalid("inputs changed during native link"));
        }
        let bytes = fs::read(dir.join(".link-times")).map_err(io)?;
        let mut reader = WireReader::new(&bytes);
        let cpu = Duration::from_nanos(reader.read_u64()?);
        let elapsed = Duration::from_nanos(reader.read_u64()?);
        reader.finish()?;
        fs::remove_file(dir.join(".link-times")).map_err(io)?;
        fs::remove_file(dir.join(".link-input")).map_err(io)?;
        Ok((cpu, elapsed))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Captured,
    Cached(&'a [String]),
}

type LinkSymbols = Vec<(PathBuf, Vec<String>)>;

fn symbol_fingerprint(symbols: &[(PathBuf, Vec<String>)]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    for (path, names) in symbols {
        let path = path.as_os_str().as_encoded_bytes();
        hash.update(&path.len().to_le_bytes()).update(path);
        hash.update(&names.len().to_le_bytes());
        for name in names {
            hash.update(&name.len().to_le_bytes())
                .update(name.as_bytes());
        }
    }
    hash.finalize()
}

fn managed_output(relative: &Path) -> bool {
    let mut parts = relative.iter().skip(1);
    let Some(group) = parts.next() else {
        return false;
    };
    if group == "deps" {
        return parts
            .next()
            .is_some_and(|unit| unit.as_encoded_bytes().ends_with(b"-native"));
    }
    group == "build" || parts.next().is_some_and(|part| part == "build")
}

fn relocate(record: &[u8], old: &Path, current: &Path) -> Result<Vec<u8>> {
    let mut reader = WireReader::new(record);
    let mut bytes = Vec::with_capacity(record.len());
    let mut writer = WireWriter::new(&mut bytes);
    while !reader.is_empty() {
        let arg = reader.read_str()?;
        let path = arg
            .strip_prefix("-L")
            .or_else(|| arg.strip_prefix("-B"))
            .or_else(|| arg.strip_prefix("-Wl,"))
            .unwrap_or(arg);
        if let Ok(relative) = Path::new(path).strip_prefix(old)
            && managed_output(relative)
        {
            let prefix = &arg[..arg.len() - path.len()];
            writer.write_str(&format!("{prefix}{}", text(&current.join(relative))?))?;
        } else {
            writer.write_str(arg)?;
        }
    }
    Ok(bytes)
}

fn link_arguments(dir: &Path, old: &Path, current: &Path) -> Result<Vec<u8>> {
    let record = fs::read(dir.join("link")).map_err(io)?;
    if old == current {
        return Ok(record);
    }
    relocate(&record, old, current)
}

pub(super) fn finish(
    (build_dir, dir): (&Path, &Path),
    exe: &Path,
    source: Source<'_>,
    before_link: impl FnOnce(&[PathBuf]) -> Result<LinkSymbols>,
) -> Result<(bool, Duration, Duration)> {
    let linker_record = fs::read(dir.join(LINKER_FILE)).map_err(io)?;
    let (captured_program, old_root) = linker_info(&linker_record)?;
    let current;
    let program = match source {
        Source::Captured => captured_program,
        Source::Cached(args) => {
            current = resolve_program(linker_of(args))?;
            &current
        }
    };
    let record = link_arguments(dir, old_root, build_dir)?;
    let inputs = LinkInputs::read(&record, program)?;
    let stamp = dir.join("linked");
    let old = fs::read(&stamp).ok().filter(|bytes| bytes.len() == 96);
    if let Source::Cached(args) = source
        && let Some(old) = &old
        && inputs.accepts(args, exe, old)?
    {
        return Ok((false, Duration::ZERO, Duration::ZERO));
    }
    let captured = match source {
        Source::Captured => Some(inputs.captured_times(dir)?),
        Source::Cached(_) => None,
    };
    let names = before_link(&inputs.paths)?;
    let symbols = symbol_fingerprint(&names);
    let (cpu, captured_elapsed) = if let Some(times) = captured {
        times
    } else {
        let unchanged =
            !names.is_empty() && old.is_some_and(|old| old[64..] == symbols.as_bytes()[..]);
        let fresh = dir.join(".relinked");
        let (code, cpu) = link(&record, &fresh, program, dir)?;
        if code != 0 {
            return Err(invalid("native relink failed"));
        }
        if LinkInputs::read(&record, program)?.hash != inputs.hash {
            return Err(invalid("inputs changed during native relink"));
        }
        if unchanged && exe.is_file() && digest(&fresh)? == digest(exe)? {
            fs::remove_file(fresh).map_err(io)?;
        } else {
            fs::rename(fresh, exe).map_err(io)?;
        }
        (cpu, Duration::ZERO)
    };
    let mut bytes = [0; 96];
    bytes[..32].copy_from_slice(inputs.hash.as_bytes());
    bytes[32..64].copy_from_slice(digest(exe)?.as_bytes());
    bytes[64..].copy_from_slice(symbols.as_bytes());
    fs::write(stamp, bytes).map_err(io)?;
    Ok((true, cpu, captured_elapsed))
}
