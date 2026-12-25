//! One crate case observed in both lanes of a gate run (D51): the reference by
//! one recorded run of the pinned tools, the candidate by the replay of each
//! recorded compile invocation through the forced compiler role, followed by
//! the same test executables. No test reruns (D39).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use receipt::canonical;
use receipt::capability::Capability;

use super::detect::missed;
use super::order::identity;
use super::output::Build;
use super::package::Package;
use super::record::{Invocation, RECORD_DIR};
use super::recording::{record_build, refused};
use super::run::{Attempts, CaseRun, Tools, unpack};
use crate::failure::Failure;
use crate::generate::comment::{Comment, comment};
use crate::generate::execution::{CONTROL, PROXY};
use crate::generate::process::{Scratch, outcome, run, run_within};
use crate::run::{Lane, Outcome, OutcomeKind};

/// The limit of one unit process of a detection replay; the comparison path keeps the 60 s default.
const DETECTION_LIMIT: Duration = Duration::from_secs(300);
/// The limit of the one reference build of a crate case.
pub(super) const REFERENCE_LIMIT: Duration = Duration::from_secs(600);
/// Variables of the recorded environment that belong to Cargo's own run.
const RECORDING: [&str; 4] = ["CARGO_MAKEFLAGS", "MAKEFLAGS", "RUSTC_WRAPPER", RECORD_DIR];

/// The forced compiler role of one candidate run.
pub(crate) struct Forced<'a> {
    pub(crate) pin: &'a Path,
    pub(crate) role: &'a Path,
    /// The directory of the manifest, which holds `vendor/`.
    pub(crate) corpus: &'a Path,
    /// The line of the candidate descriptor.
    pub(crate) line: &'a [u8],
}

/// The outputs of the replayed units.
#[derive(Default)]
struct Files {
    /// Reference output path to replayed output path.
    paths: BTreeMap<PathBuf, PathBuf>,
    /// The same by the identity of the reference file, for uplifted links.
    identities: BTreeMap<(u64, u64), PathBuf>,
    /// The private output directory of each replayed unit.
    directories: Vec<PathBuf>,
}

impl Files {
    fn replaced(&self, path: &Path) -> Option<&PathBuf> {
        if let Some(new) = self.paths.get(path) {
            return Some(new);
        }
        self.identities.get(&identity(path)?)
    }

    /// Records that the unit of `reference` wrote its outputs into `own`.
    fn record(&mut self, reference: &Path, own: PathBuf) -> Result<(), Failure> {
        let entries = std::fs::read_dir(&own)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|error| Failure::at(&own, error))?;
        for entry in entries {
            let old = reference.join(entry.file_name());
            self.identities
                .extend(identity(&old).map(|found| (found, entry.path())));
            self.paths.insert(old, entry.path());
        }
        self.directories.push(own);
        Ok(())
    }

    fn redirected(&self, value: &OsStr) -> OsString {
        self.replaced(Path::new(value))
            .map_or_else(|| value.to_owned(), |new| new.clone().into_os_string())
    }

    /// `name=path` of `--extern` with the replayed path.
    fn external(&self, value: &OsStr) -> OsString {
        let bytes = value.as_bytes();
        let Some(at) = bytes.iter().position(|byte| *byte == b'=') else {
            return value.to_owned();
        };
        let path = self.redirected(OsStr::from_bytes(&bytes[at + 1..]));
        let mut joined = bytes[..=at].to_vec();
        joined.extend(path.into_vec());
        OsString::from_vec(joined)
    }
}

fn dependency(directory: impl AsRef<Path>) -> [OsString; 2] {
    let mut value = OsString::from("dependency=");
    value.push(directory.as_ref());
    ["-L".into(), value]
}

/// The replay of the recorded units in order.
struct Replay<'a> {
    forced: &'a Forced<'a>,
    /// The output directories of the reference run.
    references: BTreeSet<PathBuf>,
    files: Files,
}

impl Replay<'_> {
    /// The value of `-L`: a search of a reference output directory becomes a
    /// search of the replayed ones.
    fn search(&self, value: &OsStr) -> Vec<OsString> {
        let searched = value
            .as_bytes()
            .strip_prefix(b"dependency=")
            .map(|path| Path::new(OsStr::from_bytes(path)));
        if !searched.is_some_and(|path| self.references.contains(path)) {
            return vec!["-L".into(), value.to_owned()];
        }
        let replayed = self.files.directories.iter();
        replayed.flat_map(dependency).collect()
    }

    fn flagged(&self, flag: &str, value: &OsStr, own: &Path) -> Vec<OsString> {
        match flag {
            "--out-dir" => vec![flag.into(), own.into()],
            "--extern" => vec![flag.into(), self.files.external(value)],
            _ => self.search(value),
        }
    }
}

fn incremental(arg: &OsStr, own: &Path) -> OsString {
    let Some((flag, _)) = arg
        .to_str()
        .and_then(|text| text.split_once("incremental="))
    else {
        return arg.to_owned();
    };
    let mut value = OsString::from(format!("{flag}incremental="));
    value.push(own.join("incremental"));
    value
}

/// The arguments of one unit, writing into `own`.
fn arguments(replay: &Replay<'_>, args: &[OsString], own: &Path) -> Vec<OsString> {
    let mut rewritten = Vec::with_capacity(args.len());
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let text = arg.to_str().unwrap_or_default();
        if matches!(text, "--out-dir" | "--extern" | "-L")
            && let Some(value) = rest.next()
        {
            rewritten.extend(replay.flagged(text, value, own));
        } else {
            rewritten.push(incremental(arg, own));
        }
    }
    rewritten
}

/// Whether a unit with these arguments generates code.
fn emits_code(args: &[OsString]) -> bool {
    args.iter()
        .filter_map(|arg| arg.to_str()?.strip_prefix("--emit="))
        .flat_map(|list| list.split(','))
        .map(|entry| entry.split('=').next().unwrap_or_default())
        .any(|kind| !matches!(kind, "metadata" | "dep-info"))
}

fn role_command(
    replay: &Replay<'_>,
    invocation: &Invocation,
    args: &[OsString],
    lane: &str,
) -> Command {
    let mut command = Command::new(replay.forced.role);
    let redirected = invocation
        .env
        .iter()
        .map(|(name, value)| (name, replay.files.redirected(value)));
    command
        .args(args)
        .current_dir(&invocation.cwd)
        .env_clear()
        .envs(redirected);
    for name in CONTROL.iter().chain(&RECORDING).chain(&[PROXY]) {
        command.env_remove(name);
    }
    command
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_FORCE_LANE", lane)
        .env("CRABINARY_CANDIDATE_FD", "0");
    command
}

/// Replays one unit into `own`. A returned outcome is the difference that ends
/// the candidate.
fn unit(
    replay: &Replay<'_>,
    invocation: &Invocation,
    own: &Path,
) -> Result<Option<Outcome>, Failure> {
    let name = invocation
        .value("--crate-name")
        .unwrap_or_default()
        .to_string_lossy();
    let args = arguments(replay, &invocation.args, own);
    let mut command = role_command(replay, invocation, &args, "ProductCode");
    let output = run(&mut command, Some(replay.forced.line))?;
    if !output.status.success() {
        return Ok(Some(refused(&name, &output)));
    }
    if emits_code(&args) && comment(own)? == Comment::Reference {
        let mut fallback = outcome(output.status, Lane::ProductCode, name.into_owned());
        fallback.kind = OutcomeKind::Fallback;
        return Ok(Some(fallback));
    }
    Ok(None)
}

/// Replays one unit into `own` in the reference lane. A returned capability is
/// the one that the unit misses.
fn detected(
    replay: &Replay<'_>,
    invocation: &Invocation,
    own: &Path,
) -> Result<Option<Capability>, Failure> {
    let name = invocation.value("--crate-name").unwrap_or_default();
    let args = arguments(replay, &invocation.args, own);
    let mut command = role_command(replay, invocation, &args, "ReferenceCode");
    let output = run_within(&mut command, Some(replay.forced.line), DETECTION_LIMIT)?;
    if output.status.success() {
        return Ok(None);
    }
    if let Some(capability) = missed(&output) {
        return Ok(Some(capability));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(Failure::tool(format!(
        "{}: {}: {stderr}",
        name.display(),
        output.status
    )))
}

fn out_dir(invocation: &Invocation) -> Result<PathBuf, Failure> {
    invocation
        .value("--out-dir")
        .map(PathBuf::from)
        .ok_or_else(|| Failure::tool("a compile invocation without --out-dir"))
}

/// Replays every recorded unit in order, each into its own directory below
/// `root`, until `step` returns what ends the replay.
fn replay_units<T>(
    forced: &Forced<'_>,
    invocations: &[Invocation],
    root: &Path,
    step: fn(&Replay<'_>, &Invocation, &Path) -> Result<Option<T>, Failure>,
) -> Result<Result<Files, T>, Failure> {
    let references = invocations
        .iter()
        .map(out_dir)
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut replay = Replay {
        forced,
        references,
        files: Files::default(),
    };
    for (index, invocation) in invocations.iter().enumerate() {
        let own = root.join(index.to_string());
        std::fs::create_dir_all(&own).map_err(|error| Failure::at(&own, error))?;
        if let Some(end) = step(&replay, invocation, &own)? {
            return Ok(Err(end));
        }
        replay.files.record(&out_dir(invocation)?, own)?;
    }
    Ok(Ok(replay.files))
}

/// Replays every recorded unit in the reference lane with the candidate record
/// `line` and returns the first capability that a unit misses.
pub(super) fn detect_units(
    forced: &Forced<'_>,
    invocations: &[Invocation],
    root: &Path,
    line: &[u8],
) -> Result<Option<Capability>, Failure> {
    let forced = Forced { line, ..*forced };
    Ok(replay_units(&forced, invocations, root, detected)?.err())
}

/// Points each executable of `build` at its replayed output, so that no
/// candidate test runs a reference binary.
fn redirect(files: &Files, build: &mut Build) -> Result<(), Failure> {
    for executable in &mut build.executables {
        let new = files
            .replaced(Path::new(&executable.path))
            .ok_or_else(|| Failure::tool(format!("{}: no replayed output", executable.path)))?;
        executable.path = new.display().to_string();
    }
    build.dylib_files = build
        .dylib_files
        .iter()
        .map(|file| files.replaced(file).unwrap_or(file).clone())
        .collect();
    Ok(())
}

/// The observation of one lane: each test name and outcome in the canonical
/// bytes of the run.
fn observed(lane: Lane, run: &CaseRun) -> Result<Outcome, Failure> {
    let bytes = canonical::to_vec(run).map_err(|error| Failure::tool(error.to_string()))?;
    Ok(Outcome {
        exit_status: 0,
        kind: OutcomeKind::Ok,
        lane,
        panic: None,
        stdout: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// One unpacked case and its recorded reference build.
pub(super) struct Recorded {
    tools: Tools,
    scratch: Scratch,
    package: Package,
    build: Build,
    invocations: Vec<Invocation>,
}

/// Unpacks the case and records its reference build. The corpus directory is
/// canonical, because Cargo resolves the vendor path from the package root.
pub(super) fn recorded(
    forced: &Forced<'_>,
    archive: &Path,
    lock: &Path,
) -> Result<Recorded, Failure> {
    let directory = forced
        .corpus
        .canonicalize()
        .map_err(|error| Failure::at(forced.corpus, error))?;
    let tools = Tools::new(forced.pin.to_path_buf(), &directory)?;
    let scratch = Scratch::new("crate")?;
    let package = unpack(archive, lock, &scratch.0)?;
    let (build, invocations) = record_build(&tools, &package, &scratch.0)?;
    Ok(Recorded {
        tools,
        scratch,
        package,
        build,
        invocations,
    })
}

impl Recorded {
    pub(super) fn invocations(&self) -> &[Invocation] {
        &self.invocations
    }

    /// The directory `name` of the case for the outputs of one replay.
    pub(super) fn replay_root(&self, name: &str) -> PathBuf {
        self.scratch.0.join(name)
    }

    /// The test run of `self.build` below `target`, observed for `lane`.
    fn tested(&self, target: &str, lane: Lane) -> Result<Outcome, Failure> {
        let target = self.scratch.0.join(target);
        let run = self
            .tools
            .run_tests(&self.package, &self.build, &target, Attempts::Single)?;
        observed(lane, &run)
    }
}

/// The reference and candidate observations of the crate case of `archive`
/// and `lock`.
pub(crate) fn crate_pair(
    forced: &Forced<'_>,
    archive: &Path,
    lock: &Path,
) -> Result<(Outcome, Outcome), Failure> {
    let mut unpacked = recorded(forced, archive, lock)?;
    let reference = unpacked.tested("target", Lane::ReferenceCode)?;
    let root = unpacked.replay_root("replay");
    let candidate = match replay_units(forced, unpacked.invocations(), &root, unit)? {
        Ok(files) => {
            redirect(&files, &mut unpacked.build)?;
            unpacked.tested("replay", Lane::ProductCode)?
        }
        Err(difference) => difference,
    };
    Ok((reference, candidate))
}
