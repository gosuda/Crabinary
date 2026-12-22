use super::dag::{Build, Product, allocated_bytes, child_cpu_time, thread_cpu_time};
use super::stored::{Environment, TOOL, Validation, digest};
use super::{CrabinaryError, Result, invalid, io, text};
use crate::adapter::{ArtifactKind, DepReadEntry, DepReadKind, SealedReadLog, SnapshotHash};
use crate::cache::{GenerationRequest, LookupResult, ReadOutcome, remap_to_logical};
use crate::codegen_policy::SUPPORTED_DEV_POLICY_TARGET;
use crate::plan::{
    BuildDirective, PlannedUnit, TargetKind, TomlArena, TomlDoc, TomlLimits, has_rerun_if_changed,
    parse_build_script_directives,
};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};

fn identifier(s: &str) -> String {
    s.replace('-', "_").to_ascii_uppercase()
}

pub(super) fn package_environment(
    root: &Path,
    unit: &PlannedUnit,
    name: &str,
) -> Result<Environment> {
    let manifest = root.join(&unit.manifest_dir);
    let path = manifest.join("Cargo.toml");
    let mut vars = Environment::from([
        (
            "CARGO_MANIFEST_DIR".into(),
            text(&manifest)?.trim_end_matches('/').to_owned(),
        ),
        ("CARGO_MANIFEST_PATH".into(), text(&path)?.to_owned()),
        ("CARGO_PKG_NAME".into(), unit.package_name.clone()),
        ("CARGO_PKG_VERSION".into(), unit.package_version.clone()),
        ("CARGO_CRATE_NAME".into(), name.to_owned()),
    ]);
    let version = unit.package_version.split('+').next().unwrap_or_default();
    let (version, pre) = version.split_once('-').unwrap_or((version, ""));
    for (part, value) in ["MAJOR", "MINOR", "PATCH"]
        .into_iter()
        .zip(version.split('.'))
    {
        vars.insert(format!("CARGO_PKG_VERSION_{part}"), value.to_owned());
    }
    vars.insert("CARGO_PKG_VERSION_PRE".into(), pre.to_owned());
    let data = fs::read_to_string(path).map_err(io)?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&data, TomlLimits::CARGO, &mut arena)?;
    let pkg = doc
        .root()
        .get("package")
        .ok_or_else(|| invalid("missing package"))?;
    for key in [
        "authors",
        "description",
        "homepage",
        "repository",
        "license",
        "license-file",
        "rust-version",
        "readme",
    ] {
        let value = match pkg.get(key) {
            Some(n) if n.is_array() => n
                .children()
                .map(|c| c.as_str(&mut String::new()).map(str::to_owned))
                .collect::<Result<Vec<_>>>()?
                .join(":"),
            Some(n) if !n.is_table() => n.as_str(&mut String::new()).unwrap_or_default().to_owned(),
            _ => String::new(),
        };
        vars.insert(format!("CARGO_PKG_{}", identifier(key)), value);
    }
    if unit.kind == TargetKind::Bin {
        vars.insert("CARGO_BIN_NAME".into(), unit.target_name.clone());
    }
    Ok(vars)
}

pub(super) fn environment(
    build: &Build<'_>,
    unit: &PlannedUnit,
    name: &str,
) -> Result<Environment> {
    let mut vars = package_environment(build.root, unit, name)?;
    if !unit.out_dir_rel.is_empty() {
        vars.insert(
            "OUT_DIR".into(),
            text(&build.options.build_dir().join(&unit.out_dir_rel))?.to_owned(),
        );
    }
    if let Some(s) = &unit.script_env {
        vars.extend([
            ("OPT_LEVEL".into(), s.opt_level.to_owned()),
            ("DEBUG".into(), s.debug.to_string()),
            ("PROFILE".into(), s.profile.to_owned()),
            ("TARGET".into(), s.target.clone()),
            ("HOST".into(), SUPPORTED_DEV_POLICY_TARGET.to_owned()),
            (
                "RUSTC".into(),
                env::var("RUSTC").unwrap_or_else(|_| "rustc".into()),
            ),
            ("NUM_JOBS".into(), build.jobs.to_string()),
            ("CARGO_ENCODED_RUSTFLAGS".into(), s.rustflags.join("\u{1f}")),
        ]);
        for f in &unit.features {
            vars.insert(format!("CARGO_FEATURE_{}", identifier(f)), "1".into());
        }
        for cfg in build.cfg.lines() {
            let (key, value) = cfg.split_once('=').unwrap_or((cfg, ""));
            let entry = vars
                .entry(format!("CARGO_CFG_{}", identifier(key)))
                .or_default();
            if !entry.is_empty() {
                entry.push(',');
            }
            entry.push_str(value.trim_matches('"'));
        }
    }
    Ok(vars)
}

pub(super) fn run_environment(unit: &PlannedUnit, env: &Environment) -> Environment {
    let mut vars = env.clone();
    if let Some(s) = &unit.script_env
        && let Some(linker) = unit
            .rustflags
            .strip_suffix(s.rustflags.as_slice())
            .and_then(|options| options.last())
            .and_then(|flag| flag.strip_prefix("-Clinker="))
    {
        vars.insert("RUSTC_LINKER".into(), linker.to_owned());
    }
    vars
}

fn directives(data: &str) -> Result<Vec<BuildDirective<'_>>> {
    let mut out = Vec::new();
    parse_build_script_directives(data, 16 * 1024 * 1024, &mut out)?;
    Ok(out)
}

pub(super) fn apply(
    unit: &PlannedUnit,
    owner: &PlannedUnit,
    stdout: &str,
    env: &mut Environment,
    args: &mut Vec<String>,
) -> Result<()> {
    use BuildDirective as D;
    for directive in directives(stdout)? {
        if unit.kind == TargetKind::BuildScript {
            if let D::Metadata { key, value } = directive
                && let Some(links) = &owner.links
            {
                env.insert(
                    format!("DEP_{}_{}", identifier(links), identifier(key)),
                    value.to_owned(),
                );
            }
            continue;
        }
        match directive {
            D::RustcCfg(cfg) => args.push(format!("--cfg={cfg}")),
            D::RustcCheckCfg(cfg) => args.push(format!("--check-cfg={cfg}")),
            D::RustcEnv { key, value } => {
                env.insert(key.into(), value.into());
            }
            D::RustcLinkLib(lib) => args.push(format!("-l{lib}")),
            D::RustcLinkSearch(path) => args.push(format!("-L{path}")),
            D::RustcFlags(flags) => args.extend(flags.split_whitespace().map(str::to_owned)),
            D::RustcLinkArg(arg) => args.push(format!("-Clink-arg={arg}")),
            D::ScopedLinkArg { scope, value } => {
                let selected = match scope {
                    "rustc-link-arg-bin" => value
                        .split_once('=')
                        .filter(|(name, _)| *name == unit.target_name)
                        .map(|(_, arg)| arg),
                    "rustc-link-arg-bins" if unit.kind == TargetKind::Bin => Some(value),
                    "rustc-link-arg-tests" if unit.is_test => Some(value),
                    "rustc-link-arg-examples" if unit.kind == TargetKind::Example => Some(value),
                    "rustc-link-arg-benches" if unit.kind == TargetKind::Bench => Some(value),
                    "rustc-link-arg-cdylib" | "rustc-cdylib-link-arg"
                        if unit.crate_types.iter().any(|t| t == "cdylib") =>
                    {
                        Some(value)
                    }
                    _ => None,
                };
                if let Some(arg) = selected {
                    args.push(format!("-Clink-arg={arg}"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn apply_links(stdout: &str, args: &mut Vec<String>) -> Result<()> {
    for directive in directives(stdout)? {
        match directive {
            BuildDirective::RustcLinkLib(lib) => args.push(format!("-l{lib}")),
            BuildDirective::RustcLinkSearch(path) => args.push(format!("-L{path}")),
            _ => {}
        }
    }
    Ok(())
}

struct Script<'a, 'b> {
    build: &'a Build<'b>,
    dir: &'a Path,
    out: &'a Path,
    stdout: &'a Path,
    validation: Validation<'a>,
}

fn capture() -> Result<File> {
    memfd_create("build-script", MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(|err| io(err.into()))
}

fn supervisor_launch(
    build: &Build<'_>,
    permit: &super::permit::PermitGuard,
) -> Result<Option<(PathBuf, String)>> {
    if build.options.cancellation.is_none() && !permit.is_borrowed() {
        return Ok(None);
    }
    Ok(Some((
        super::inputs::binary(false)?,
        std::process::id().to_string(),
    )))
}

fn wait_for_script(
    build: &Build<'_>,
    child: &mut Child,
    cpu: &mut Duration,
    supervised: bool,
) -> Result<ExitStatus> {
    let pid = Pid::from_child(child);
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    let abnormal = loop {
        if build.options.cancelled() {
            let killed = kill_process_group(pid, Signal::KILL).or_else(|_| child.kill());
            child.wait().map_err(io)?;
            killed.map_err(io)?;
            return Err(CrabinaryError::Cancelled);
        }
        match waitid(WaitId::Pid(pid), options) {
            Ok(Some(info)) => break supervised && info.terminating_signal().is_some(),
            Ok(None) => std::thread::park_timeout(Duration::from_millis(5)),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => {
                let _ = kill_process_group(pid, Signal::KILL).or_else(|_| child.kill());
                let _ = child.wait();
                return Err(CrabinaryError::io("build script wait", error.into()));
            }
        }
    };
    let killed: rustix::io::Result<()> = if abnormal {
        match kill_process_group(pid, Signal::KILL) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        Ok(())
    };
    let elapsed = child_cpu_time(child.id());
    let status = child.wait().map_err(io)?;
    *cpu = elapsed?;
    killed.map_err(|error| io(error.into()))?;
    Ok(status)
}

impl Script<'_, '_> {
    fn execute(
        &self,
        product: &mut Product,
        cpu: &mut Duration,
        permit: &mut super::permit::PermitGuard,
    ) -> Result<Vec<u8>> {
        let mut stdout = capture()?;
        let mut stderr = capture()?;
        let launch = supervisor_launch(self.build, permit)?;
        let supervised = launch.is_some();
        let mut command = match launch {
            Some((supervisor, parent_pid)) => {
                let mut command = Command::new(supervisor);
                command
                    .arg("--build-script-supervisor")
                    .arg(parent_pid)
                    .arg(&product.path);
                command
            }
            None => Command::new(&product.path),
        };
        command
            .env_remove("CRABINARY_OBSERVE_FILE")
            .envs(self.validation.env)
            .env_remove("CRABINARY_LSP_TRUSTED_ROOT")
            .env_remove("RUSTFLAGS")
            .current_dir(self.dir)
            .process_group(0)
            .stdout(stdout.try_clone().map_err(io)?)
            .stderr(stderr.try_clone().map_err(io)?);
        super::policy::AdmittedPolicy::isolate_child_environment(&mut command);
        command.env_remove("CRABINARY_BORROW_HANDBACK");
        if supervised {
            if let Some(handback) = permit.handback_path() {
                command.env("CRABINARY_BORROW_HANDBACK", handback);
            }
        } else {
            command.stdin(Stdio::null());
        }
        if self.build.options.cancelled() {
            return Err(CrabinaryError::Cancelled);
        }
        let mut child = permit.spawn(&mut command)?;
        let waited = wait_for_script(self.build, &mut child, cpu, supervised);
        permit.clear_child()?;
        let status = waited?;
        stderr.rewind().map_err(io)?;
        stderr.read_to_end(&mut product.messages).map_err(io)?;
        stdout.rewind().map_err(io)?;
        if !status.success() {
            product.failed = true;
            stdout.read_to_end(&mut product.messages).map_err(io)?;
            return Ok(Vec::new());
        }
        let mut bytes = Vec::new();
        stdout
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        Ok(bytes)
    }

    fn snapshot(&self, dir: &Path) -> Result<BTreeMap<PathBuf, SnapshotHash>> {
        let mut files = Vec::new();
        let exclude = [
            self.validation.target,
            self.validation.final_target,
            self.build.store.root(),
        ];
        super::inputs::walk(dir, &exclude, &mut files)?;
        files
            .into_iter()
            .map(|path| {
                let hash = digest(&path)?;
                Ok((path, hash))
            })
            .collect()
    }

    fn verify_input(
        &self,
        inputs: &BTreeMap<PathBuf, SnapshotHash>,
        read: &DepReadEntry<'_>,
    ) -> Result<bool> {
        let path = Path::new(read.key);
        let unchanged = if let Some(before) = inputs.get(path) {
            Some(*before) == read.value_hash
        } else if path.starts_with(self.dir) && path.is_dir() {
            let mut before = inputs
                .iter()
                .filter(|(file, _)| file.starts_with(path))
                .peekable();
            if before.peek().is_none() {
                return Ok(false);
            }
            before.eq(&self.snapshot(path)?)
        } else {
            return Ok(false);
        };
        if read.kind == DepReadKind::DirectoryEntry {
            return Ok(unchanged);
        }
        if !unchanged {
            return Err(invalid(format!(
                "generator input changed during execution: {}",
                path.display()
            )));
        }
        Ok(true)
    }

    fn observations(
        &mut self,
        stdout: &str,
        inputs: &BTreeMap<PathBuf, SnapshotHash>,
    ) -> Result<Option<SealedReadLog>> {
        use crate::cache::DepReadResolver;
        let parsed = directives(stdout)?;
        let mut buf = Vec::new();
        let mut cacheable = true;
        let dir = self.dir;
        let out = self.out;
        let mut record = |kind, key: &str| -> Result<()> {
            let mut read = DepReadEntry {
                kind,
                key,
                value_hash: None,
            };
            read.value_hash = self
                .validation
                .resolve(&read)
                .ok_or_else(|| invalid(format!("unreadable generator input {key}")))?;
            if matches!(kind, DepReadKind::SourceFile | DepReadKind::DirectoryEntry) {
                cacheable &= self.verify_input(inputs, &read)?;
            }
            if read.value_hash.is_none() {
                read.kind = if kind == DepReadKind::EnvVar {
                    DepReadKind::AbsentEnvVar
                } else {
                    DepReadKind::AbsentFile
                };
            }
            SealedReadLog::append_entry(&mut buf, &read)
        };
        if !has_rerun_if_changed(&parsed) {
            record(DepReadKind::DirectoryEntry, text(dir)?)?;
        }
        for directive in parsed {
            match directive {
                BuildDirective::RerunIfChanged(path) => {
                    record(DepReadKind::SourceFile, text(&dir.join(path))?)?;
                }
                BuildDirective::RerunIfEnvChanged(key) => record(DepReadKind::EnvVar, key)?,
                _ => {}
            }
        }
        record(DepReadKind::BuildScriptOutput, text(out)?)?;
        cacheable.then(|| SealedReadLog::seal(buf)).transpose()
    }

    fn generate(
        &mut self,
        request: GenerationRequest<'_>,
        product: &mut Product,
        cpu: &mut Duration,
        permit: &mut super::permit::PermitGuard,
    ) -> Result<()> {
        fs::create_dir_all(self.out).map_err(io)?;
        let inputs = self.snapshot(self.dir)?;
        let bytes = self.execute(product, cpu, permit)?;
        if product.failed {
            return Ok(());
        }
        let log = std::str::from_utf8(&bytes)
            .map_err(CrabinaryError::from)
            .and_then(|stdout| self.observations(stdout, &inputs));
        let log = match log {
            Ok(log) => log,
            Err(error) => {
                product.failed = true;
                writeln!(product.messages, "crabinary: {error}").map_err(io)?;
                return Ok(());
            }
        };
        if self.stdout.exists() {
            fs::remove_file(self.stdout).map_err(io)?;
        }
        fs::write(self.stdout, bytes).map_err(io)?;
        if let Some(log) = log {
            product.lease = self.validation.publish(
                &self.build.store,
                request,
                log,
                &Default::default(),
                &[(ArtifactKind::Other, self.stdout.to_owned())],
                &mut product.messages,
            )?;
        }
        Ok(())
    }
}

pub(super) fn run(
    build: &Build<'_>,
    unit: &PlannedUnit,
    env: &Environment,
    product: &mut Product,
    permit: &mut super::permit::PermitGuard,
) -> Result<()> {
    let start = Instant::now();
    let cpu = thread_cpu_time()?;
    let dir = build.root.join(&unit.manifest_dir);
    let build_dir = build.options.build_dir();
    let out = build_dir.join(&unit.out_dir_rel);
    let stdout = product.path.with_file_name("directives");
    let before = allocated_bytes(&out, Some(&stdout))?;
    let logical = remap_to_logical(&stdout, build.root, build_dir);
    let mut hasher = blake3::Hasher::new();
    hasher
        .update(b"build-script")
        .update(TOOL.as_bytes())
        .update(digest(&product.path)?.as_bytes());
    for (k, v) in env {
        hasher
            .update(k.as_bytes())
            .update(&[0])
            .update(v.as_bytes())
            .update(&[0]);
    }
    let parent = product.lease.take();
    let parents: Vec<_> = parent.iter().collect();
    let request = GenerationRequest {
        k1: SnapshotHash::from_bytes(*hasher.finalize().as_bytes()),
        unit_id: unit.unit_id,
        config_id: unit.config_id,
        tool_version: TOOL,
        codegen_path: unit.codegen_path,
        required_outputs: &[(ArtifactKind::Other, &logical)],
        predecessors: &parents,
    };
    let mut script = Script {
        build,
        dir: &dir,
        out: &out,
        stdout: &stdout,
        validation: Validation {
            root: build.root,
            target: build_dir,
            final_target: &build.target,
            env,
            interfaces: &BTreeMap::new(),
        },
    };
    let LookupResult {
        decision,
        outcome,
        comparison,
        first_changed_input,
        ..
    } = build.store.lookup_k1(request, &mut script.validation)?;
    let mut record = build.record(unit, "build-script", decision, first_changed_input);
    drop(comparison);
    let mut child_cpu = Duration::ZERO;
    if let ReadOutcome::Stored(lease) = outcome {
        script.validation.materialize(&lease)?;
        product.lease = Some(lease);
    } else {
        script.generate(request, product, &mut child_cpu, permit)?;
    }
    if !product.failed {
        let data = fs::read_to_string(&stdout).map_err(io)?;
        for directive in directives(&data)? {
            if let BuildDirective::Warning(msg) = directive {
                writeln!(product.messages, "{msg}").map_err(io)?;
            }
        }
        product.directives = Some(data);
    }
    record.additional_bytes = allocated_bytes(&out, Some(&stdout))?.saturating_sub(before);
    record.cpu_time = thread_cpu_time()?
        .saturating_sub(cpu)
        .saturating_add(child_cpu);
    record.elapsed_time = start.elapsed();
    product.records.push(record);
    Ok(())
}
