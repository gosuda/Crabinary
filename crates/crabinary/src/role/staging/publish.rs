//! Install one inventory of the attempt, including retained object evidence.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use receipt::digest::Digest;

use super::dep_info::Dependencies;
use super::{Staging, dep_info, named_outputs, options};

struct Output {
    staged: PathBuf,
    destination: PathBuf,
    backup: Option<PathBuf>,
    kind: fs::FileType,
}

fn takes_separate_value(arg: &str) -> bool {
    matches!(
        arg,
        "-o" | "--out-dir"
            | "--emit"
            | "--crate-name"
            | "--crate-type"
            | "--edition"
            | "--target"
            | "--sysroot"
            | "--cfg"
            | "--check-cfg"
            | "--extern"
            | "--print"
            | "--error-format"
            | "--json"
            | "--color"
            | "--diagnostic-width"
            | "--remap-path-prefix"
            | "--explain"
            | "--cap-lints"
            | "--force-warn"
            | "-L"
            | "-l"
            | "-C"
            | "--codegen"
            | "-A"
            | "--allow"
            | "-W"
            | "--warn"
            | "-D"
            | "--deny"
            | "-F"
            | "--forbid"
    )
}

fn inputs(args: &[OsString]) -> impl Iterator<Item = &Path> {
    let flags = options(args);
    let mut value = false;
    let positional = flags.iter().filter(move |arg| {
        if value {
            value = false;
            return false;
        }
        value = arg.to_str().is_some_and(takes_separate_value);
        !arg.as_encoded_bytes().starts_with(b"-")
    });
    positional
        .chain(args.iter().skip(flags.len() + 1))
        .filter(|arg| *arg != "-")
        .map(Path::new)
}

#[cfg(unix)]
type Identity = (u64, u64);

#[cfg(not(unix))]
type Identity = PathBuf;

#[cfg(unix)]
fn identity(path: &Path, metadata: &fs::Metadata) -> Result<Identity, PathBuf> {
    let id = platform::artifact::file_identity(metadata).map_err(|_| path.to_owned())?;
    Ok((id.device(), id.node()))
}

#[cfg(not(unix))]
fn identity(path: &Path, _metadata: &fs::Metadata) -> Result<Identity, PathBuf> {
    path.canonicalize().map_err(|_| path.to_owned())
}

fn replacing(
    path: &Path,
    kind: fs::FileType,
    sources: &BTreeSet<Identity>,
) -> Result<bool, PathBuf> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(path.to_owned()),
    };
    let target = if metadata.is_symlink() {
        fs::metadata(path).map_err(|_| path.to_owned())?
    } else {
        metadata
    };
    if !kind.is_file() || !target.is_file() || sources.contains(&identity(path, &target)?) {
        return Err(path.to_owned());
    }
    Ok(true)
}

fn inventory(staging: &Staging) -> Result<Vec<Output>, PathBuf> {
    let mut files = Vec::new();
    for (private, real) in &staging.directories {
        let entries = fs::read_dir(private).map_err(|_| private.clone())?;
        for entry in entries {
            let entry = entry.map_err(|_| private.clone())?;
            let destination = real.join(entry.file_name());
            let kind = entry.file_type().map_err(|_| entry.path())?;
            files.push(Output {
                staged: entry.path(),
                destination,
                backup: None,
                kind,
            });
        }
    }
    Ok(files)
}

fn source_identity(path: &Path) -> Result<Identity, PathBuf> {
    let metadata = fs::metadata(path).map_err(|_| path.to_owned())?;
    identity(path, &metadata)
}

fn protect_sources(
    files: &mut [Output],
    args: &[OsString],
    dependencies: &Dependencies,
) -> Result<(), PathBuf> {
    let discovered = dependencies
        .sources()
        .map(|path| source_identity(Path::new(path.as_ref())));
    let sources = inputs(args)
        .map(source_identity)
        .chain(discovered)
        .collect::<Result<BTreeSet<_>, _>>()?;
    for (index, file) in files.iter_mut().enumerate() {
        if replacing(&file.destination, file.kind, &sources)? {
            file.backup = Some(file.staged.with_file_name(format!(".previous-{index}")));
        }
    }
    Ok(())
}

fn requested_paths(args: &[OsString]) -> Result<BTreeSet<PathBuf>, PathBuf> {
    let mut named = BTreeSet::new();
    named_outputs(options(args), &mut named);
    named
        .into_iter()
        .map(|path| path.canonicalize().map_err(|_| path))
        .collect()
}

fn digests(files: &[Output], args: &[OsString]) -> Result<Vec<(PathBuf, Digest)>, PathBuf> {
    let requested = requested_paths(args)?;
    let mut outputs = Vec::new();
    for file in files {
        if !file.kind.is_file()
            || (file
                .staged
                .as_os_str()
                .as_encoded_bytes()
                .ends_with(b".rcgu.o")
                && !requested.contains(&file.staged))
        {
            continue;
        }
        let bytes = fs::read(&file.staged).map_err(|_| file.destination.clone())?;
        outputs.push((file.destination.clone(), Digest::of(&bytes)));
    }
    outputs.sort_unstable_by(|left, right| left.0.as_os_str().cmp(right.0.as_os_str()));
    Ok(outputs)
}

fn rollback(staging: &mut Staging, installed: &[Output], mut failure: PathBuf) -> PathBuf {
    for file in installed.iter().rev() {
        let restored = match &file.backup {
            Some(backup) => fs::rename(backup, &file.destination),
            None => fs::rename(&file.destination, &file.staged),
        };
        if restored.is_ok() {
            continue;
        }
        failure.clone_from(file.backup.as_ref().unwrap_or(&file.destination));
        if let Some(recovery_dir) = file.backup.as_deref().and_then(Path::parent) {
            staging.directories.remove(recovery_dir);
        }
    }
    failure
}

fn install(
    staging: &mut Staging,
    files: &[Output],
    dependencies: Dependencies,
    stdout: &mut impl Write,
) -> Result<(), PathBuf> {
    for file in files {
        if let Some(backup) = &file.backup {
            fs::hard_link(&file.destination, backup).map_err(|_| file.destination.clone())?;
        }
    }
    for (index, file) in files.iter().enumerate() {
        if fs::rename(&file.staged, &file.destination).is_err() {
            return Err(rollback(staging, &files[..index], file.destination.clone()));
        }
    }
    dependencies
        .emit(stdout)
        .map_err(|path| rollback(staging, files, path))
}

impl Staging {
    fn prepare(&self) -> Result<(Vec<Output>, Dependencies), PathBuf> {
        let mut files = inventory(self)?;
        if files.is_empty() && self.capture.as_ref().is_none_or(|capture| !capture.stdout) {
            return Ok((files, Dependencies::default()));
        }
        let dependencies = dep_info::prepare(self)?;
        protect_sources(&mut files, &self.args, &dependencies)?;
        Ok((files, dependencies))
    }

    /// Installs the attempt without computing private report digests.
    pub(in crate::role) fn publish(self) -> Result<(), PathBuf> {
        self.publish_to(&mut io::stdout())
    }

    pub(super) fn publish_to(mut self, stdout: &mut impl Write) -> Result<(), PathBuf> {
        let (files, dependencies) = self.prepare()?;
        install(&mut self, &files, dependencies, stdout)
    }

    /// Reports only files installed from this attempt's private directories.
    pub(in crate::role) fn publish_report(mut self) -> Result<Vec<(PathBuf, Digest)>, PathBuf> {
        let (files, dependencies) = self.prepare()?;
        let outputs = digests(&files, &self.args)?;
        install(&mut self, &files, dependencies, &mut io::stdout())?;
        Ok(outputs)
    }
}
