use super::{CliCommand, CliRequest, CoordinatorKey, CrabinaryError, Result, invalid, io, text};
use crate::adapter::{
    ConfigId, DependencyManifestPath, PassMask, SavedDisk, SnapshotHash, TrustGrant,
    WorkspaceTrust, locate_adapter_bin, locate_crabinary_bin,
};
use crate::codegen_policy::{
    AdapterClient, CargoLayout, PASS_MASK_ENV, SUPPORTED_DEV_POLICY_TARGET, parse_pass_mask,
};
use crate::plan::{
    BuildPlan, CargoConfigInputs, DependencyManifest, PlanCommand, PlanOptions, TargetSelection,
    TomlArena, TomlDoc, TomlLimits, TomlNode, TomlValueKind, WorkspacePlanInput,
    plan_from_saved_disk,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::Component;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{env, fs};

fn inherited_child_input(name: &OsStr) -> bool {
    !matches!(
        name.to_str(),
        Some(
            "CRABINARY_LSP_TRUSTED_ROOT"
                | "CRABINARY_POLICY_LOG"
                | "CRABINARY_STORAGE_POLICY"
                | "CRABINARY_OBSERVE_FILE"
        )
    )
}

const PRESENTATION_INPUTS: [&str; 4] = ["CARGO_BUILD_JOBS", "CARGO_TERM_COLOR", "NO_COLOR", "PWD"];

fn exclude_unread_controls(source: &str, unread: &mut Vec<&str>) {
    if source.contains("include") || source.contains("path") || source.contains("concat_idents") {
        unread.clear();
        return;
    }
    for suffix in source.split("env").skip(1) {
        let Some((name, _)) = suffix
            .strip_prefix("!(\"")
            .and_then(|args| args.split_once('"'))
            .filter(|(name, _)| !name.contains('\\'))
        else {
            unread.clear();
            return;
        };
        unread.retain(|control| *control != name);
    }
}

fn is_unsupported_cargo_env(name: &str) -> bool {
    if matches!(
        name,
        "CARGO_TARGET_DIR"
            | "CARGO_BUILD_TARGET_DIR"
            | "CARGO_BUILD_BUILD_DIR"
            | "CARGO_BUILD_JOBS"
            | "CARGO_BUILD_RUSTFLAGS"
    ) {
        return false;
    }
    if name.starts_with("CARGO_PROFILE_") {
        return true;
    }
    if name.starts_with("CARGO_BUILD_") {
        return true;
    }
    if name.starts_with("CARGO_TARGET_") {
        let suffix = name.rsplit('_').next().unwrap_or_default();
        return suffix != "RUSTFLAGS" && suffix != "RUNNER";
    }
    false
}

fn planner_utf8_value(name: &str) -> bool {
    matches!(
        name,
        "CARGO_ENCODED_RUSTFLAGS" | "RUSTFLAGS" | "CARGO_BUILD_RUSTFLAGS" | "CRABINARY_DEV_POLICY"
    ) || name == PASS_MASK_ENV
        || name == TARGET_RUSTFLAGS_ENV.as_str()
}

fn validate_planner_env(name: &str, value: &OsStr) -> Result<()> {
    if is_unsupported_cargo_env(name) {
        return Err(invalid(format!(
            "unsupported Cargo configuration variable {name}; Crabinary does not apply it"
        )));
    }
    if planner_utf8_value(name) && value.to_str().is_none() {
        return Err(invalid(format!("{name} is not valid UTF-8")));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplainMode {
    First,
    Full,
}

pub(super) struct Options<'a> {
    pub root: PathBuf,
    manifest: PathBuf,
    pub(super) invocation: PathBuf,
    package_dirs: PackageDirs,
    pub(super) configs: Vec<(String, String)>,
    pub(super) cancellation: Option<&'a AtomicBool>,
    pub target: Option<PathBuf>,
    target_dir: PathBuf,
    build_dir: Option<PathBuf>,
    config_env: BTreeMap<String, ConfigEnv>,
    pub jobs: usize,
    packages: Vec<&'a str>,
    features: Vec<&'a str>,
    targets: Vec<TargetSelection<'a>>,
    flags: BTreeSet<&'a str>,
    profile: Option<&'a str>,
    pub trailing: Vec<&'a str>,
    pub format: &'a str,
    pub color: &'a str,
    pub explain: Option<ExplainMode>,
    pub explain_file: Option<&'a str>,
}

pub(super) fn binary(adapter: bool) -> Result<PathBuf> {
    let (key, name, found) = if adapter {
        (
            "CRABINARY_ADAPTER_BIN",
            "crabinary-rustc-1-100",
            locate_adapter_bin(),
        )
    } else {
        ("CRABINARY_BIN", "crabinary", locate_crabinary_bin())
    };
    if found.is_err()
        && env::var_os(key).is_none()
        && let Some(path) = target_binary(name, None, |key: &str| env::var_os(key))
    {
        return path.canonicalize().map_err(io);
    }
    found?.canonicalize().map_err(io)
}

pub(super) fn target_binary(
    name: &str,
    workspace: Option<&Path>,
    var: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let root = workspace.map(Path::to_path_buf).or_else(|| {
        var("CARGO_MANIFEST_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::current_dir().ok())
    });
    let mut directories: Vec<PathBuf> = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
        .into_iter()
        .filter_map(&var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .collect();
    if let Some(build_dir) = var("CARGO_BUILD_BUILD_DIR").filter(|value| !value.is_empty()) {
        let base = root.as_deref().unwrap_or(Path::new(""));
        directories.push(base.join(expand_build_dir(&build_dir, root.as_deref(), &var)));
    }
    if let Some(root) = root.as_deref() {
        directories.push(root.join("target"));
    }
    directories
        .into_iter()
        .flat_map(|directory| {
            ["debug", "release"].map(|profile| directory.join(profile).join(name))
        })
        .find(|path| path.is_file())
}

fn expand_build_dir(
    raw: &OsStr,
    workspace: Option<&Path>,
    var: &impl Fn(&str) -> Option<OsString>,
) -> PathBuf {
    let Some(mut dir) = raw.to_str().map(str::to_owned) else {
        return PathBuf::from(raw);
    };
    if let Some(root) = workspace {
        dir = dir.replace("{workspace-root}", &root.to_string_lossy());
    }
    let cache = var("CARGO_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            var("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| Path::new(&home).join(".cargo"))
        });
    if let Some(cache) = cache {
        dir = dir.replace("{cargo-cache-home}", &cache.to_string_lossy());
    }
    PathBuf::from(dir)
}

fn cpus() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn bounded_jobs(count: Option<usize>) -> Result<usize> {
    count
        .filter(|count| *count > 0)
        .map(|count| count.min(cpus()))
        .ok_or_else(|| invalid("jobs must be positive"))
}

fn parse_jobs(value: &str) -> Result<usize> {
    bounded_jobs(value.parse().ok())
}

fn jobs_from_env(value: &OsStr) -> Result<usize> {
    parse_jobs(
        value
            .to_str()
            .ok_or_else(|| invalid("CARGO_BUILD_JOBS is not valid UTF-8"))?,
    )
}

pub(super) fn default_jobs() -> Result<usize> {
    env::var_os("CARGO_BUILD_JOBS")
        .as_deref()
        .map_or_else(|| Ok(cpus()), jobs_from_env)
}

#[derive(Clone, Copy)]
struct Token<'a> {
    raw: &'a str,
    flag: &'a str,
    inline: Option<&'a str>,
}

impl<'a> Token<'a> {
    fn new(raw: &'a str) -> Self {
        let split = raw.split_once('=').map(|(name, arg)| (name, Some(arg)));
        let (flag, inline) = split.unwrap_or_else(|| {
            if raw.len() > 2 && ["-j", "-p", "-F"].iter().any(|s| raw.starts_with(s)) {
                (&raw[..2], Some(&raw[2..]))
            } else {
                (raw, None)
            }
        });
        Self { raw, flag, inline }
    }
}

fn nearest(start: &Path) -> Result<PathBuf> {
    start
        .ancestors()
        .map(|d| d.join("Cargo.toml"))
        .find(|file| file.is_file())
        .ok_or_else(|| invalid(format!("no Cargo.toml for {}", start.display())))
}

fn workspace(manifest: &Path) -> Result<PathBuf> {
    let package = manifest
        .parent()
        .ok_or_else(|| invalid("manifest has no directory"))?;
    let source = fs::read_to_string(manifest).map_err(io)?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
    let explicit = doc
        .get_str(&["package", "workspace"], &mut String::new())?
        .map(|path| package.join(path).canonicalize())
        .transpose()
        .map_err(io)?;
    for dir in package.ancestors() {
        if explicit.as_deref().is_some_and(|root| root != dir) {
            continue;
        }
        let file = dir.join("Cargo.toml");
        if !file.is_file() {
            continue;
        }
        let contents = if dir == package {
            source.clone()
        } else {
            fs::read_to_string(&file).map_err(io)?
        };
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(&contents, TomlLimits::CARGO, &mut arena)?;
        if doc.root().get("workspace").is_none() {
            continue;
        }
        if dir == package || package_in_workspace(dir, &contents, package)? {
            return Ok(dir.to_owned());
        }
        if explicit.is_none() && package_excluded(dir, &contents, package)? {
            return Ok(package.to_owned());
        }
        return Err(invalid(format!(
            "current package believes it's in a workspace when it's not: {}",
            package.display()
        )));
    }
    if explicit.is_some() {
        return Err(invalid(
            "package.workspace does not name an owning workspace",
        ));
    }
    Ok(package.to_owned())
}

#[derive(Default)]
struct Tree {
    files: Vec<String>,
    members: Vec<(String, String)>,
    dependencies: Vec<(String, String)>,
    selected: Vec<String>,
}

static TARGET_RUSTFLAGS_ENV: LazyLock<String> = LazyLock::new(|| {
    let triple = SUPPORTED_DEV_POLICY_TARGET
        .replace('-', "_")
        .to_ascii_uppercase();
    format!("CARGO_TARGET_{triple}_RUSTFLAGS")
});

pub(super) struct EnvVars {
    pub(super) encoded_rustflags: Option<String>,
    pub(super) rustflags: Option<String>,
    pub(super) build_rustflags: Option<String>,
    pub(super) target_rustflags: Option<String>,
    dev_policy: Option<String>,
    pass_mask: Option<PassMask>,
}

impl EnvVars {
    pub(super) fn read() -> Result<Self> {
        Self::from_vars(env::vars_os())
    }

    pub(super) fn from_vars(vars: impl Iterator<Item = (OsString, OsString)>) -> Result<Self> {
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in vars {
            if let Some(name) = name.to_str() {
                validate_planner_env(name, &value)?;
                if let Some(value) = value.to_str() {
                    values.insert(name.to_owned(), value.to_owned());
                }
            }
        }
        Ok(Self {
            encoded_rustflags: values.get("CARGO_ENCODED_RUSTFLAGS").cloned(),
            rustflags: values.get("RUSTFLAGS").cloned(),
            build_rustflags: values.get("CARGO_BUILD_RUSTFLAGS").cloned(),
            target_rustflags: values.get(TARGET_RUSTFLAGS_ENV.as_str()).cloned(),
            dev_policy: values.get("CRABINARY_DEV_POLICY").cloned(),
            pass_mask: values
                .get(PASS_MASK_ENV)
                .map(String::as_str)
                .map(parse_pass_mask)
                .transpose()?,
        })
    }
}

impl<'a> Options<'a> {
    fn empty() -> Self {
        Self {
            root: PathBuf::new(),
            manifest: PathBuf::new(),
            invocation: PathBuf::new(),
            package_dirs: PackageDirs::default(),
            configs: Vec::new(),
            cancellation: None,
            target: None,
            target_dir: PathBuf::new(),
            build_dir: None,
            config_env: BTreeMap::new(),
            jobs: 0,
            packages: Vec::new(),
            features: Vec::new(),
            targets: Vec::new(),
            flags: BTreeSet::new(),
            profile: None,
            trailing: Vec::new(),
            format: "human",
            color: "auto",
            explain: None,
            explain_file: None,
        }
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancellation
            .is_some_and(|cancelled| cancelled.load(Ordering::Acquire))
    }

    pub fn parse(request: &'a CliRequest) -> Result<Self> {
        Self::parse_with_env(request, |name| env::var_os(name))
    }

    pub(super) fn parse_with_env(
        request: &'a CliRequest,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self> {
        let mut opt = Self::empty();
        opt.parse_args(request)?;
        if opt.jobs == 0
            && let Some(value) = var("CARGO_BUILD_JOBS")
        {
            opt.jobs = jobs_from_env(&value)?;
        }
        opt.check_formats()?;
        let settings = opt.locate(request, &var)?;
        opt.configure(settings, &var)?;
        opt.check_trust(request)?;
        opt.package_dirs = opt.discover_packages()?;
        Ok(opt)
    }

    fn parse_args(&mut self, request: &'a CliRequest) -> Result<()> {
        let mut args = request.args.iter().map(String::as_str);
        while let Some(raw) = args.next() {
            if raw == "--" {
                self.trailing.extend(args);
                break;
            }
            self.apply(request, &Token::new(raw), &mut args)?;
        }
        Ok(())
    }

    fn apply(
        &mut self,
        request: &'a CliRequest,
        token: &Token<'a>,
        args: &mut impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        if self.switch(token.flag, token.inline) {
            return Ok(());
        }
        let Token { raw, flag, inline } = *token;
        let mut value = || {
            inline
                .or_else(|| args.next())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| invalid(format!("{flag} requires a value")))
        };
        match flag {
            "--manifest-path" => self.manifest = request.workspace_root.join(value()?),
            "--target-dir" => self.target = Some(PathBuf::from(value()?)),
            "--jobs" | "-j" => self.jobs = parse_jobs(value()?)?,
            "--package" | "-p" => self.packages.push(value()?),
            "--features" | "-F" => self
                .features
                .extend(value()?.split([',', ' ']).filter(|s| !s.is_empty())),
            "--profile" => self.profile = Some(value()?),
            "--color" => self.color = value()?,
            "--message-format" => self.format = value()?,
            "--explain" => {
                self.explain = Some(match inline {
                    None => ExplainMode::First,
                    Some("full") => ExplainMode::Full,
                    Some(_) => return Err(invalid("--explain accepts only =full")),
                });
            }
            "--explain-file" => self.explain_file = Some(value()?),
            "--bin" => self.targets.push(TargetSelection::Bin(Some(value()?))),
            "--test" => self
                .targets
                .insert(0, TargetSelection::Test(Some(value()?))),
            "--example" => self.targets.push(TargetSelection::Example(Some(value()?))),
            _ if !raw.starts_with('-') && request.command == CliCommand::Test => {
                self.trailing.push(raw);
            }
            _ => return Err(invalid(format!("unknown flag {raw}"))),
        }
        Ok(())
    }

    fn switch(&mut self, flag: &'a str, inline: Option<&'a str>) -> bool {
        if inline.is_none() && matches!(flag, "--verbose" | "-v" | "--quiet" | "-q") {
            return true;
        }
        if inline.is_none()
            && matches!(
                flag,
                "--locked"
                    | "--offline"
                    | "--workspace"
                    | "--all-features"
                    | "--no-default-features"
                    | "--no-run"
                    | "--no-fail-fast"
                    | "--release"
            )
        {
            self.flags.insert(flag);
            return true;
        }
        let target = match flag {
            "--bins" => TargetSelection::Bin(None),
            "--tests" => TargetSelection::Test(None),
            "--lib" => TargetSelection::Lib,
            "--doc" => TargetSelection::Doc,
            "--all-targets" => TargetSelection::All,
            "--examples" => TargetSelection::Example(None),
            _ => return false,
        };
        self.targets.push(target);
        true
    }

    fn check_formats(&self) -> Result<()> {
        let color_ok = matches!(self.color, "auto" | "never" | "always");
        let format_ok = matches!(
            self.format,
            "short"
                | "human"
                | "json"
                | "json-render-diagnostics"
                | "json-diagnostic-short"
                | "json-diagnostic-rendered-ansi"
        );
        if color_ok && format_ok {
            Ok(())
        } else {
            Err(invalid("unsupported diagnostic format or color"))
        }
    }

    fn locate(
        &mut self,
        request: &CliRequest,
        var: &impl Fn(&str) -> Option<OsString>,
    ) -> Result<CargoSettings> {
        if self.manifest.as_os_str().is_empty() {
            self.manifest = nearest(&request.workspace_root)?;
        }
        self.manifest = self.manifest.canonicalize().map_err(io)?;
        self.root = workspace(&self.manifest)?;
        self.invocation = request.workspace_root.canonicalize().map_err(io)?;
        cargo_settings(&self.invocation, var)
    }

    fn configure(
        &mut self,
        settings: CargoSettings,
        var: &impl Fn(&str) -> Option<OsString>,
    ) -> Result<()> {
        if self.jobs == 0 {
            self.jobs = settings.jobs.unwrap_or_else(|| Ok(cpus()))?;
        }
        let target = self
            .target
            .as_ref()
            .map(|path| self.invocation.join(path))
            .or_else(|| {
                ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
                    .into_iter()
                    .filter_map(var)
                    .find(|value| !value.is_empty())
                    .map(|value| self.invocation.join(value))
            })
            .or(settings.target)
            .unwrap_or_else(|| self.root.join("target"));
        self.target_dir = resolve_output_dir(&target)?;
        self.build_dir = var("CARGO_BUILD_BUILD_DIR")
            .filter(|value| !value.is_empty())
            .map(|value| (self.invocation.clone(), value))
            .or(settings.build)
            .map(|(base, value)| {
                resolve_output_dir(&base.join(expand_build_dir(&value, Some(&self.root), var)))
            })
            .transpose()?;
        self.config_env = settings.env;
        self.configs = settings.configs;
        Ok(())
    }

    pub(super) fn build_dir(&self) -> &Path {
        self.build_dir.as_deref().unwrap_or(&self.target_dir)
    }

    fn output_dirs(&self) -> [&Path; 2] {
        [&self.target_dir, self.build_dir()]
    }

    fn check_trust(&self, request: &CliRequest) -> Result<()> {
        let grant = request
            .trust
            .grant()
            .ok_or_else(|| CrabinaryError::TrustDenied {
                workspace: self.root.clone(),
                operation: "compile",
            })?;
        let trusted = grant.workspace_root.canonicalize().map_err(io)?;
        if !self.root.starts_with(&trusted) {
            return Err(CrabinaryError::TrustDenied {
                workspace: self.root.clone(),
                operation: "compile outside grant",
            });
        }
        if self.flags.contains("--locked") && !self.root.join("Cargo.lock").is_file() {
            return Err(invalid("Cargo.lock missing with --locked"));
        }
        Ok(())
    }

    pub fn key(&self, request: &CliRequest) -> Result<CoordinatorKey> {
        self.key_in(request, env::vars_os())
    }

    pub(super) fn config_id(
        &self,
        request: &CliRequest,
        vars: impl Iterator<Item = (OsString, OsString)>,
    ) -> ConfigId {
        let mut configuration = blake3::Hasher::new();
        self.hash_configuration(&mut configuration, request);
        let mut environment: BTreeMap<_, _> = vars
            .filter(|(name, _)| inherited_child_input(name))
            .collect();
        for name in [
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTFLAGS",
            "CARGO_BUILD_RUSTFLAGS",
            TARGET_RUSTFLAGS_ENV.as_str(),
            "RUSTC",
            "CRABINARY_DEV_POLICY",
            PASS_MASK_ENV,
        ] {
            if let Some(value) = environment.get(OsStr::new(name)) {
                hash_text(&mut configuration, name);
                configuration.update(value.as_encoded_bytes()).update(&[0]);
            }
        }
        configuration.update(&[0]);
        for (name, entry) in &self.config_env {
            let key = OsStr::new(name);
            if inherited_child_input(key) && (entry.force || !environment.contains_key(key)) {
                environment.insert(key.to_owned(), OsString::from(&entry.value));
            }
        }
        if !self.package_dirs.scripts
            && PRESENTATION_INPUTS
                .iter()
                .any(|name| environment.contains_key(OsStr::new(name)))
            && let Ok(unread) = self.unread_controls()
        {
            for name in unread {
                environment.remove(OsStr::new(name));
            }
        }
        hash_count(&mut configuration, environment.len());
        for (name, value) in environment {
            configuration
                .update(name.as_encoded_bytes())
                .update(&[0])
                .update(value.as_encoded_bytes())
                .update(&[0]);
        }
        ConfigId(SnapshotHash::from_bytes(
            *configuration.finalize().as_bytes(),
        ))
    }

    fn unread_controls(&self) -> Result<Vec<&'static str>> {
        let mut unread = PRESENTATION_INPUTS.to_vec();
        for path in self.source_paths()? {
            if path.extension() == Some(OsStr::new("rs")) {
                let source = fs::read_to_string(&path).map_err(io)?;
                exclude_unread_controls(&source, &mut unread);
            } else if path.file_name() == Some(OsStr::new("Cargo.toml")) {
                let manifest = fs::read_to_string(&path).map_err(io)?;
                if manifest.contains("proc-macro") || manifest.contains("path") {
                    unread.clear();
                }
            }
            if unread.is_empty() {
                break;
            }
        }
        Ok(unread)
    }

    pub(super) fn key_in(
        &self,
        request: &CliRequest,
        vars: impl Iterator<Item = (OsString, OsString)>,
    ) -> Result<CoordinatorKey> {
        let vars: Vec<_> = vars.collect();
        for (name, value) in &vars {
            if let Some(name) = name.to_str() {
                validate_planner_env(name, value)?;
            }
        }
        let config_id = self.config_id(request, vars.into_iter());
        let mut outputs = blake3::Hasher::new();
        self.hash_outputs(&mut outputs, request);
        Ok(CoordinatorKey {
            snapshot: self.snapshot()?,
            config_id,
            trust: request
                .trust
                .grant()
                .map_or(WorkspaceTrust::Untrusted, |grant| {
                    WorkspaceTrust::Trusted(TrustGrant::with_capabilities(
                        self.root.clone(),
                        grant.capabilities(),
                    ))
                }),
            check_only: request.command == CliCommand::Check,
            requested_outputs_hash: SnapshotHash::from_bytes(*outputs.finalize().as_bytes()),
        })
    }

    fn hash_configuration(&self, h: &mut blake3::Hasher, request: &CliRequest) {
        hash_command(h, request.command);
        hash_path(h, &self.manifest, &self.root);
        for dir in self.output_dirs() {
            hash_path(h, dir, &self.root);
        }
        hash_count(h, self.configs.len());
        for (path, source) in &self.configs {
            hash_path(h, Path::new(path), &self.root);
            hash_text(h, source);
        }
        let jobs = if self.package_dirs.scripts {
            self.jobs
        } else {
            0
        };
        hash_count(h, jobs);
        hash_optional(h, self.profile);
        let mut features = self.features.clone();
        features.sort_unstable();
        features.dedup();
        hash_count(h, features.len());
        for feature in features {
            hash_text(h, feature);
        }
        hash_count(h, self.flags.len());
        for flag in &self.flags {
            hash_text(h, flag);
        }
    }

    fn hash_outputs(&self, h: &mut blake3::Hasher, request: &CliRequest) {
        hash_command(h, request.command);
        hash_path(h, &self.manifest, &self.root);
        h.update(&[u8::from(self.flags.contains("--workspace"))]);
        let mut packages = self.packages.clone();
        packages.sort_unstable();
        packages.dedup();
        hash_count(h, packages.len());
        for package in packages {
            hash_text(h, package);
        }
        let mut targets: Vec<String> = self.targets.iter().map(target_descriptor).collect();
        targets.sort_unstable();
        hash_count(h, targets.len());
        for target in targets {
            hash_text(h, &target);
        }
        hash_count(h, self.trailing.len());
        for arg in &self.trailing {
            hash_text(h, arg);
        }
    }

    fn source_paths(&self) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        let exclude = self.output_dirs();
        walk(&self.root, &exclude, &mut files)?;
        for dir in &self.package_dirs.dependencies {
            if dir.is_absolute() {
                walk(dir, &exclude, &mut files)?;
            }
        }
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }

    pub fn snapshot(&self) -> Result<SavedDisk> {
        Self::snapshot_paths(&self.source_paths()?)
    }

    fn snapshot_paths(files: &[PathBuf]) -> Result<SavedDisk> {
        let mut hash = blake3::Hasher::new();
        for path in files {
            hash.update(path.as_os_str().as_encoded_bytes())
                .update(&[0]);
            hash.update(super::stored::digest(path)?.as_bytes());
        }
        Ok(SavedDisk(SnapshotHash::from_bytes(
            *hash.finalize().as_bytes(),
        )))
    }

    pub fn plan(
        &self,
        request: &CliRequest,
        adapter: &Path,
    ) -> Result<(BuildPlan, PathBuf, String, super::stored::Environment)> {
        let env = EnvVars::read()?;
        let (layout, target) = self.probe(adapter)?;
        let (tree, snapshot) = self.scan()?;
        let (dep_files, dep_manifests) = dependencies(&layout, &self.output_dirs())?;
        let cfg_text = host_cfg(&[])?;
        let cfg: Vec<&str> = cfg_text.lines().collect();
        let files: Vec<&str> = tree
            .files
            .iter()
            .chain(&dep_files)
            .map(String::as_str)
            .collect();
        let members: Vec<(&str, &str)> = tree
            .members
            .iter()
            .map(|(p, v)| (p.as_str(), v.as_str()))
            .collect();
        let dependency: Vec<DependencyManifest<'_>> = dep_manifests
            .iter()
            .map(|(m, source)| DependencyManifest {
                path: &m.path,
                text: source,
                source: Some(&m.source),
            })
            .chain(
                tree.dependencies
                    .iter()
                    .map(|(path, text)| DependencyManifest {
                        path,
                        text,
                        source: None,
                    }),
            )
            .collect();
        let config_pairs: Vec<_> = self
            .configs
            .iter()
            .map(|(path, source)| (path.as_str(), source.as_str()))
            .collect();
        let packages: Vec<&str> = self
            .packages
            .iter()
            .copied()
            .chain(tree.selected.iter().map(String::as_str))
            .collect();
        let root_manifest = fs::read_to_string(self.root.join("Cargo.toml")).map_err(io)?;
        let lockfile = read_optional(&self.root.join("Cargo.lock"))?.unwrap_or_default();
        let policy = read_optional(&self.root.join("crabinary.toml"))?;
        let input = WorkspacePlanInput {
            snapshot,
            workspace_root: text(&self.root)?,
            root_manifest_toml: &root_manifest,
            member_manifests: &members,
            lockfile_toml: &lockfile,
            dependency_manifests: &dependency,
            files: &files,
            toolchain: super::stored::digest(adapter)?,
            options: self.plan_options(&cfg),
            config: CargoConfigInputs {
                config_tomls: &config_pairs,
                env_cargo_encoded_rustflags: env.encoded_rustflags.as_deref(),
                env_rustflags: env.rustflags.as_deref(),
                env_build_rustflags: env.build_rustflags.as_deref(),
                env_target_rustflags: env.target_rustflags.as_deref(),
                pass_mask: env.pass_mask,
                crabinary_toml: policy.as_deref(),
                env_crabinary_dev_policy: env.dev_policy.as_deref(),
                ..CargoConfigInputs::default()
            },
            target_triple: SUPPORTED_DEV_POLICY_TARGET,
            host_triple: SUPPORTED_DEV_POLICY_TARGET,
            command: plan_command(request.command)?,
            package_filter: &packages,
            features: &self.features,
            all_features: self.flags.contains("--all-features"),
            no_default_features: self.flags.contains("--no-default-features"),
            release: self.flags.contains("--release"),
        };
        let (plan, effective_cfg) = plan_with_cfg(&input, &cfg_text)?;
        self.check_executable_paths(&plan)?;
        let config_env = self
            .config_env
            .iter()
            .filter(|(name, entry)| entry.force || env::var_os(name).is_none())
            .map(|(name, entry)| (name.clone(), entry.value.clone()))
            .collect();
        Ok((plan, target, effective_cfg.unwrap_or(cfg_text), config_env))
    }

    fn check_executable_paths(&self, plan: &BuildPlan) -> Result<()> {
        use crate::plan::TargetKind;

        for unit in &plan.units {
            if unit.source.is_some()
                || !matches!(unit.kind, TargetKind::BuildScript | TargetKind::ProcMacro)
            {
                continue;
            }
            if unit.manifest_dir.is_absolute()
                || !self
                    .root
                    .join(&unit.crate_root)
                    .canonicalize()
                    .map_err(io)?
                    .starts_with(&self.root)
            {
                return Err(CrabinaryError::TrustDenied {
                    workspace: self.root.join(&unit.manifest_dir),
                    operation: "execute workspace code outside the grant",
                });
            }
        }
        Ok(())
    }

    pub(super) fn no_run(&self) -> bool {
        self.flags.contains("--no-run")
    }

    fn plan_options<'s>(&'s self, cfg: &'s [&'s str]) -> PlanOptions<'s> {
        PlanOptions {
            targets: &self.targets,
            target_cfg: cfg,
            host_cfg: cfg,
            explicit_target: false,
            profile: self.profile,
            test_args: &self.trailing,
            no_run: self.no_run(),
            no_fail_fast: self.flags.contains("--no-fail-fast"),
        }
    }

    fn probe(&self, adapter: &Path) -> Result<(CargoLayout, PathBuf)> {
        let mut client = AdapterClient::spawn_binary(adapter)?;
        let invocation = if self.invocation.starts_with(&self.root)
            && self.invocation.join("Cargo.toml").is_file()
        {
            self.invocation.as_path()
        } else {
            self.manifest.parent().unwrap_or(&self.root)
        };
        let layout = client.probe_cargo_layout(
            text(invocation)?,
            None,
            !self.flags.contains("--offline"),
        )?;
        client.shutdown()?;
        Ok((layout, self.target_dir.clone()))
    }

    fn discover_packages(&self) -> Result<PackageDirs> {
        let source = fs::read_to_string(self.root.join("Cargo.toml")).map_err(io)?;
        let manifests = manifests_under(&self.root, &self.output_dirs())?;
        let mut packages = package_dirs(&self.root, &source, &manifests)?;
        let dir = self
            .manifest
            .parent()
            .and_then(|dir| dir.strip_prefix(&self.root).ok())
            .ok_or_else(|| invalid("requested manifest outside workspace"))?;
        if manifests.get(dir) != Some(&self.manifest)
            || !dir.as_os_str().is_empty() && !packages.members.contains(dir)
        {
            return Err(invalid("requested manifest is not a workspace member"));
        }
        let mut pending = std::mem::take(&mut packages.dependencies);
        let mut seen = BTreeSet::new();
        while let Some(dir) = pending.pop() {
            if packages.members.contains(&dir) || !seen.insert(dir.clone()) {
                continue;
            }
            let path = self.root.join(&dir).join("Cargo.toml");
            let source = fs::read_to_string(path).map_err(io)?;
            let deps = manifest_path_deps(&source, &dir, &self.root, None)?;
            packages.scripts |= deps.scripts;
            pending.extend(
                deps.paths
                    .into_iter()
                    .filter(|target| target.is_absolute() || manifests.contains_key(target)),
            );
        }
        packages.dependencies.extend(seen);
        Ok(packages)
    }

    fn scan(&self) -> Result<(Tree, SavedDisk)> {
        let mut tree = Tree::default();
        let paths = self.source_paths()?;
        let snapshot = Self::snapshot_paths(&paths)?;
        for path in paths {
            let rel = path.strip_prefix(&self.root).unwrap_or(&path);
            tree.files.push(text(rel)?.to_owned());
        }
        for dir in &self.package_dirs.members {
            let rel = dir.join("Cargo.toml");
            self.member(&self.root.join(&rel), text(&rel)?, &mut tree)?;
        }
        for dir in &self.package_dirs.dependencies {
            let rel = dir.join("Cargo.toml");
            let source = fs::read_to_string(self.root.join(&rel)).map_err(io)?;
            tree.dependencies.push((text(&rel)?.to_owned(), source));
        }
        Ok((tree, snapshot))
    }

    fn member(&self, path: &Path, rel: &str, tree: &mut Tree) -> Result<()> {
        let source = fs::read_to_string(path).map_err(io)?;
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
        let Some(name) = doc
            .get_str(&["package", "name"], &mut String::new())?
            .map(str::to_owned)
        else {
            return Ok(());
        };
        if self.flags.contains("--workspace")
            || (self.packages.is_empty() && path == self.manifest.as_path() && rel != "Cargo.toml")
        {
            tree.selected.push(name);
        }
        if rel != "Cargo.toml" {
            tree.members.push((rel.to_owned(), source));
        }
        Ok(())
    }
}

/// Resolves the owning workspace root and saved-work identity for a CLI or editor request.
///
/// # Errors
/// Rejects untrusted requests and unreadable or invalid workspace inputs.
pub fn coordinator_target(request: &CliRequest) -> Result<(PathBuf, CoordinatorKey)> {
    let options = Options::parse(request)?;
    let key = options.key(request)?;
    Ok((options.root.clone(), key))
}

/// Resolves the owning workspace root without checking trust.
///
/// # Errors
/// Rejects unreadable or invalid workspace inputs.
pub fn workspace_root_for(request: &CliRequest) -> Result<PathBuf> {
    let mut options = Options::empty();
    options.parse_args(request)?;
    options.check_formats()?;
    options.locate(request, &|name| env::var_os(name))?;
    Ok(options.root)
}

fn hash_command(h: &mut blake3::Hasher, command: CliCommand) {
    let tag = match command {
        CliCommand::Check => "check",
        CliCommand::Build => "build",
        CliCommand::Run => "run",
        CliCommand::Test => "test",
        CliCommand::Lsp => "lsp",
    };
    hash_text(h, tag);
}

fn hash_path(h: &mut blake3::Hasher, path: &Path, root: &Path) {
    let relative = path.strip_prefix(root).unwrap_or(path);
    h.update(relative.as_os_str().as_encoded_bytes())
        .update(&[0]);
}

fn hash_text(h: &mut blake3::Hasher, value: &str) {
    h.update(value.as_bytes()).update(&[0]);
}

fn hash_count(h: &mut blake3::Hasher, count: usize) {
    h.update(&u64::try_from(count).unwrap_or(u64::MAX).to_le_bytes());
}

fn hash_optional(h: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(value) => {
            h.update(&[1]);
            hash_text(h, value);
        }
        None => {
            h.update(&[0]);
        }
    }
}

fn target_descriptor(target: &TargetSelection<'_>) -> String {
    match target {
        TargetSelection::Lib => "lib".to_owned(),
        TargetSelection::Bin(Some(name)) => format!("bin:{name}"),
        TargetSelection::Bin(None) => "bin".to_owned(),
        TargetSelection::Test(Some(name)) => format!("test:{name}"),
        TargetSelection::Test(None) => "test".to_owned(),
        TargetSelection::Example(Some(name)) => format!("example:{name}"),
        TargetSelection::Example(None) => "example".to_owned(),
        TargetSelection::Bench(Some(name)) => format!("bench:{name}"),
        TargetSelection::Bench(None) => "bench".to_owned(),
        TargetSelection::Doc => "doc".to_owned(),
        TargetSelection::All => "all".to_owned(),
    }
}

fn plan_command(command: CliCommand) -> Result<PlanCommand> {
    match command {
        CliCommand::Check => Ok(PlanCommand::Check),
        CliCommand::Build => Ok(PlanCommand::Build),
        CliCommand::Run => Ok(PlanCommand::Run),
        CliCommand::Test => Ok(PlanCommand::Test),
        CliCommand::Lsp => Err(invalid("use the LSP entrypoint")),
    }
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    if path.exists() {
        return fs::read_to_string(path).map(Some).map_err(io);
    }
    Ok(None)
}

#[derive(Default)]
struct CargoSettings {
    jobs: Option<Result<usize>>,
    target: Option<PathBuf>,
    build: Option<(PathBuf, OsString)>,
    env: BTreeMap<String, ConfigEnv>,
    configs: Vec<(String, String)>,
}

fn cargo_settings(root: &Path, var: &impl Fn(&str) -> Option<OsString>) -> Result<CargoSettings> {
    if var("CARGO_BUILD_TARGET").is_some() {
        return Err(invalid(
            "unsupported Cargo configuration variable CARGO_BUILD_TARGET",
        ));
    }
    let home = var("CARGO_HOME")
        .filter(|value| !value.is_empty())
        .map(|value| root.join(value))
        .or_else(|| {
            var("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| root.join(home).join(".cargo"))
        });
    let mut hierarchy: Vec<PathBuf> = Vec::new();
    for dir in root.ancestors().map(|path| path.join(".cargo")).chain(home) {
        for name in ["config", "config.toml"] {
            let path = dir.join(name);
            if path.is_file() && !hierarchy.contains(&path) {
                hierarchy.push(path);
                break;
            }
        }
    }
    let mut settings = CargoSettings::default();
    let mut stack = Vec::new();
    for path in hierarchy.iter().rev() {
        load_cargo_settings(path, &mut settings, &mut stack)?;
    }
    Ok(settings)
}

fn load_cargo_settings(
    path: &Path,
    settings: &mut CargoSettings,
    stack: &mut Vec<PathBuf>,
) -> Result<()> {
    let identity = fs::canonicalize(path).map_err(io)?;
    if stack.contains(&identity) || stack.len() >= 64 {
        return Err(invalid("cyclic or excessive Cargo configuration includes"));
    }
    stack.push(identity);
    let source = fs::read_to_string(path).map_err(io)?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
    let dir = path
        .parent()
        .ok_or_else(|| invalid("missing config directory"))?;
    if let Some(includes) = doc.root().get("include") {
        if !includes.is_array() {
            return Err(invalid("expected an array of Cargo config includes"));
        }
        for entry in includes.children() {
            if let Some(child) = included_config_path(dir, entry)? {
                load_cargo_settings(&child, settings, stack)?;
            }
        }
    }
    let mut scratch = String::new();
    let base = dir.parent().unwrap_or(dir);
    let build = doc.root().get("build");
    if build.and_then(|table| table.get("target")).is_some() {
        return Err(invalid("unsupported Cargo configuration: build.target"));
    }
    if let Some(jobs) = build.and_then(|table| table.get("jobs")) {
        settings.jobs = Some(if jobs.kind() == TomlValueKind::String {
            parse_jobs(jobs.as_str(&mut scratch)?)
        } else {
            bounded_jobs(jobs.as_i64().and_then(|count| usize::try_from(count).ok()))
        });
    }
    if let Some(value) = doc.get_str(&["build", "target-dir"], &mut scratch)? {
        settings.target = Some(base.join(value));
    }
    if let Some(value) = doc.get_str(&["build", "build-dir"], &mut scratch)? {
        settings.build = Some((base.to_owned(), OsString::from(value)));
    }
    if let Some(table) = doc.root().get("env").filter(|node| node.is_table()) {
        let path = text(path)?;
        for entry in table.children() {
            let (mut value, force, relative) = parse_config_env(entry, path)?;
            if relative {
                text(&relative_base(path).join(&value))?.clone_into(&mut value);
            }
            settings
                .env
                .insert(entry.key().to_owned(), ConfigEnv { value, force });
        }
    }
    let mut source = source;
    strip_config_env(&mut source)?;
    settings.configs.push((text(path)?.to_owned(), source));
    stack.pop();
    Ok(())
}

fn included_config_path(dir: &Path, entry: TomlNode<'_>) -> Result<Option<PathBuf>> {
    let mut scratch = String::new();
    let (name, optional) = if entry.is_table() {
        let name = entry
            .get("path")
            .ok_or_else(|| invalid("missing config include path"))?;
        let optional = entry
            .get("optional")
            .map(|node| {
                node.as_bool()
                    .ok_or_else(|| invalid("expected boolean optional flag"))
            })
            .transpose()?
            .unwrap_or(false);
        (name.as_str(&mut scratch)?.to_owned(), optional)
    } else {
        (entry.as_str(&mut scratch)?.to_owned(), false)
    };
    let path = dir.join(name);
    if path.extension().is_none_or(|ext| ext != "toml") {
        return Err(invalid("config includes must have a TOML extension"));
    }
    if optional && matches!(path.try_exists(), Ok(false)) {
        return Ok(None);
    }
    Ok(Some(path))
}

fn plan_with_cfg(
    input: &WorkspacePlanInput<'_>,
    builtin_cfg: &str,
) -> Result<(BuildPlan, Option<String>)> {
    let flags = input.rustflags_for_cfg()?;
    let effective = if flags.is_empty() {
        std::borrow::Cow::Borrowed(builtin_cfg)
    } else {
        std::borrow::Cow::Owned(host_cfg(&flags)?)
    };
    let flag_cfg: Vec<_> = effective.lines().collect();
    let selected = input.rustflags_with_cfg(&flag_cfg)?;
    if selected != flags {
        let next = host_cfg(&selected)?;
        let cfg: Vec<_> = next.lines().collect();
        let resolved = WorkspacePlanInput {
            options: PlanOptions {
                host_cfg: &cfg,
                target_cfg: &cfg,
                ..input.options
            },
            ..*input
        };
        return Ok((resolved.plan_with_flag_cfg(&flag_cfg)?, Some(next)));
    }
    if effective == builtin_cfg {
        return Ok((plan_from_saved_disk(input)?, None));
    }
    let cfg: Vec<_> = effective.lines().collect();
    let resolved = WorkspacePlanInput {
        options: PlanOptions {
            host_cfg: &cfg,
            target_cfg: &cfg,
            ..input.options
        },
        ..*input
    };
    Ok((
        plan_from_saved_disk(&resolved)?,
        Some(effective.into_owned()),
    ))
}

pub(super) fn host_cfg(flags: &[String]) -> Result<String> {
    let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--print", "cfg"])
        .args(flags)
        .output()
        .map_err(io)?;
    if !output.status.success() {
        return Err(invalid(String::from_utf8_lossy(&output.stderr)));
    }
    Ok(std::str::from_utf8(&output.stdout)?.to_owned())
}

type DependencyFiles<'a> = (Vec<String>, Vec<(&'a DependencyManifestPath, String)>);
fn dependencies<'a>(layout: &'a CargoLayout, exclude: &[&Path]) -> Result<DependencyFiles<'a>> {
    let mut files = Vec::new();
    let mut manifests = Vec::new();
    for m in &layout.manifests {
        let path = Path::new(&m.path);
        let mut found = Vec::new();
        walk(
            path.parent()
                .ok_or_else(|| invalid("missing registry root"))?,
            exclude,
            &mut found,
        )?;
        for file in &found {
            files.push(text(file)?.to_owned());
        }
        manifests.push((m, fs::read_to_string(path).map_err(io)?));
    }
    Ok((files, manifests))
}

struct ConfigEnv {
    value: String,
    force: bool,
}

fn strip_config_env(contents: &mut String) -> Result<()> {
    let ranges = {
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(contents.as_str(), TomlLimits::CARGO, &mut arena)?;
        let Some(table) = doc.root().get("env").filter(|node| node.is_table()) else {
            return Ok(());
        };
        let mut ranges = Vec::new();
        env_spans(table, contents, &mut ranges);
        merge_ranges(ranges)
    };
    let mut kept = String::with_capacity(contents.len());
    let mut cursor = 0;
    for (start, end) in ranges {
        if start > cursor {
            kept.push_str(&contents[cursor..start]);
        }
        cursor = cursor.max(end);
    }
    kept.push_str(&contents[cursor..]);
    *contents = kept;
    Ok(())
}

fn relative_base(path: &str) -> PathBuf {
    let parent = Path::new(path).parent().unwrap_or(Path::new(""));
    if parent.file_name().is_some_and(|name| name == ".cargo") {
        parent.parent().unwrap_or(Path::new("")).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

fn parse_config_env(entry: TomlNode<'_>, path: &str) -> Result<(String, bool, bool)> {
    let mut scratch = String::new();
    if entry.kind() == TomlValueKind::String {
        return Ok((entry.as_str(&mut scratch)?.to_owned(), false, false));
    }
    if !entry.is_table() {
        return Err(invalid(format!(
            "env entry `{}` in {path} must be a string or table",
            entry.key()
        )));
    }
    let value = entry
        .get("value")
        .filter(|node| node.kind() == TomlValueKind::String)
        .ok_or_else(|| {
            invalid(format!(
                "env entry `{}` in {path} needs a string value",
                entry.key()
            ))
        })?;
    let value = value.as_str(&mut scratch)?.to_owned();
    let force = env_flag(entry, "force", path)?;
    let relative = env_flag(entry, "relative", path)?;
    Ok((value, force, relative))
}

fn env_flag(entry: TomlNode<'_>, key: &str, path: &str) -> Result<bool> {
    match entry.get(key) {
        None => Ok(false),
        Some(node) => node.as_bool().ok_or_else(|| {
            invalid(format!(
                "env entry `{}` in {path} has non-boolean {key}",
                entry.key()
            ))
        }),
    }
}

fn env_spans(node: TomlNode<'_>, contents: &str, out: &mut Vec<(usize, usize)>) {
    let key = node.key_span();
    let span = node.span();
    let start = span.start as usize;
    let end = span.end as usize;
    let first = contents.as_bytes().get(start);
    let (start, end) = if first == Some(&b'[') {
        (start, end)
    } else if key.start >= span.start && key.end <= span.end {
        (key.start as usize, end.max(key.end as usize))
    } else {
        (start, end)
    };
    out.push(line_bounds(contents, start, end));
    for child in node.children() {
        env_spans(child, contents, out);
    }
}

fn line_bounds(contents: &str, start: usize, end: usize) -> (usize, usize) {
    let start = start.min(contents.len());
    let end = end.clamp(start, contents.len());
    let line_start = contents[..start].rfind('\n').map_or(0, |index| index + 1);
    let line_end = contents[end..]
        .find('\n')
        .map_or(contents.len(), |index| end + index + 1);
    (line_start, line_end)
}

fn merge_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn workspace_patterns(root: TomlNode<'_>) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let Some(workspace) = root.get("workspace") else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut scratch = String::new();
    let patterns = read_patterns(workspace.get("members"), "workspace.members", &mut scratch)?;
    let excludes = read_patterns(workspace.get("exclude"), "workspace.exclude", &mut scratch)?;
    Ok((patterns, excludes))
}

fn read_patterns(
    node: Option<TomlNode<'_>>,
    name: &str,
    scratch: &mut String,
) -> Result<Vec<PathBuf>> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    if !node.is_array() {
        return Err(invalid(format!("{name} must be an array of strings")));
    }
    let mut out = Vec::with_capacity(node.len());
    for item in node.children() {
        let raw = item.as_str(scratch)?;
        let path = Path::new(raw);
        if path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
        {
            return Err(invalid(format!("unsupported {name} entry `{raw}`")));
        }
        out.push(
            path.components()
                .filter_map(|component| match component {
                    Component::Normal(part) => Some(part),
                    _ => None,
                })
                .collect(),
        );
    }
    Ok(out)
}

fn manifests_under(root: &Path, exclude: &[&Path]) -> Result<BTreeMap<PathBuf, PathBuf>> {
    let mut found = Vec::new();
    walk(root, exclude, &mut found)?;
    let mut manifests = BTreeMap::new();
    for path in found {
        if path.file_name().is_some_and(|name| name == "Cargo.toml") {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| invalid("file outside workspace"))?;
            manifests.insert(rel.parent().unwrap_or(Path::new("")).to_path_buf(), path);
        }
    }
    Ok(manifests)
}

fn package_in_workspace(root: &Path, root_source: &str, package: &Path) -> Result<bool> {
    let rel = package
        .strip_prefix(root)
        .map_err(|_| invalid("package outside workspace"))?;
    let manifests = manifests_under(root, &[])?;
    Ok(package_dirs(root, root_source, &manifests)?
        .members
        .contains(rel))
}

fn package_excluded(root: &Path, root_source: &str, package: &Path) -> Result<bool> {
    let rel = package
        .strip_prefix(root)
        .map_err(|_| invalid("package outside workspace"))?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(root_source, TomlLimits::CARGO, &mut arena)?;
    let (_patterns, excludes) = workspace_patterns(doc.root())?;
    Ok(is_excluded(rel, &excludes))
}

#[derive(Default)]
pub(super) struct PackageDirs {
    pub(super) members: BTreeSet<PathBuf>,
    pub(super) dependencies: Vec<PathBuf>,
    scripts: bool,
}

pub(super) fn package_dirs(
    root: &Path,
    root_source: &str,
    manifests: &BTreeMap<PathBuf, PathBuf>,
) -> Result<PackageDirs> {
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(root_source, TomlLimits::CARGO, &mut arena)?;
    let (patterns, excludes) = workspace_patterns(doc.root())?;
    let workspace = doc.root().get("workspace").is_some();
    let mut members = BTreeSet::new();
    if doc.root().get("package").is_some() {
        members.insert(PathBuf::new());
    }
    for pattern in &patterns {
        if is_glob_path(pattern) {
            for dir in manifests.keys().filter(|dir| glob_matches(pattern, dir)) {
                members.insert(dir.clone());
            }
        } else if manifests.contains_key(pattern) {
            members.insert(pattern.clone());
        }
    }
    members.retain(|dir| dir.as_os_str().is_empty() || !is_excluded(dir, &excludes));
    let mut queue: Vec<PathBuf> = members.iter().cloned().collect();
    let mut dependencies = Vec::new();
    let mut scripts = false;
    while let Some(dir) = queue.pop() {
        let Some(path) = manifests.get(&dir) else {
            continue;
        };
        let source = fs::read_to_string(path).map_err(io)?;
        let deps = manifest_path_deps(&source, &dir, root, Some(doc.root()))?;
        scripts |= deps.scripts;
        for target in deps.paths {
            if !workspace || target.is_absolute() || is_excluded(&target, &excludes) {
                dependencies.push(target);
            } else if manifests.contains_key(&target) && members.insert(target.clone()) {
                queue.push(target);
            }
        }
    }
    Ok(PackageDirs {
        members,
        dependencies,
        scripts,
    })
}

struct ManifestDeps {
    paths: Vec<PathBuf>,
    scripts: bool,
}

fn has_build_script(manifest: TomlNode<'_>, directory: &Path) -> bool {
    let Some(package) = manifest.get("package") else {
        return false;
    };
    match package.get("build") {
        Some(value) => value.as_bool() != Some(false),
        None => directory.join("build.rs").is_file(),
    }
}

fn has_proc_macro(manifest: TomlNode<'_>) -> Result<bool> {
    let Some(lib) = manifest.get("lib") else {
        return Ok(false);
    };
    if lib.get("proc-macro").and_then(TomlNode::as_bool) == Some(true) {
        return Ok(true);
    }
    let mut scratch = String::new();
    for kind in lib
        .get("crate-type")
        .into_iter()
        .flat_map(TomlNode::children)
    {
        if kind.as_str(&mut scratch)? == "proc-macro" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn manifest_path_deps(
    source: &str,
    dir: &Path,
    root: &Path,
    workspace: Option<TomlNode<'_>>,
) -> Result<ManifestDeps> {
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(source, TomlLimits::CARGO, &mut arena)?;
    let mut scripts = has_build_script(doc.root(), &root.join(dir));
    if dir.is_absolute() && (scripts || has_proc_macro(doc.root())?) {
        return Err(CrabinaryError::TrustDenied {
            workspace: dir.to_owned(),
            operation: "execute a path dependency outside the workspace",
        });
    }
    let inherited = workspace
        .and_then(|node| node.get("workspace"))
        .and_then(|node| node.get("dependencies"));
    let mut scratch = String::new();
    let mut paths = Vec::new();
    let targets = doc.root().get("target").filter(|node| node.is_table());
    let sections =
        std::iter::once(doc.root()).chain(targets.into_iter().flat_map(TomlNode::children));
    let keys = ["dependencies", "build-dependencies"]
        .into_iter()
        .chain(workspace.map(|_| "dev-dependencies"));
    let tables = sections
        .flat_map(|section| keys.clone().filter_map(move |key| section.get(key)))
        .filter(|table| table.is_table());
    for entry in tables.flat_map(TomlNode::children) {
        let (base, spec) = if entry.get("workspace").and_then(TomlNode::as_bool) == Some(true) {
            (
                Path::new(""),
                inherited.and_then(|deps| deps.get(entry.key())),
            )
        } else {
            (dir, Some(entry))
        };
        if let Some(path) = spec.and_then(|node| node.get("path"))
            && path.kind() == TomlValueKind::String
        {
            paths.push(dependency_dir(base, path.as_str(&mut scratch)?, root)?);
        } else {
            scripts = true;
        }
    }
    Ok(ManifestDeps { paths, scripts })
}

fn resolve_output_dir(path: &Path) -> Result<PathBuf> {
    let mut prefix = path;
    let base = loop {
        match prefix.canonicalize() {
            Ok(base) => break base,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                prefix = prefix.parent().ok_or_else(|| io(err))?;
            }
            Err(err) => return Err(io(err)),
        }
    };
    let suffix = path
        .strip_prefix(prefix)
        .map_err(|_| invalid("invalid output directory prefix"))?;
    Ok(normalized_join(base, suffix))
}

fn normalized_join(mut path: PathBuf, suffix: &Path) -> PathBuf {
    for component in suffix.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            _ => path.push(component.as_os_str()),
        }
    }
    path
}

fn dependency_dir(base: &Path, raw: &str, root: &Path) -> Result<PathBuf> {
    let joined = root.join(base).join(raw);
    let path = normalized_join(PathBuf::new(), &joined);
    if let Ok(relative) = path.strip_prefix(root) {
        return Ok(relative.to_owned());
    }
    let canonical = joined.canonicalize().map_err(io)?;
    if canonical != path || root.starts_with(&canonical) {
        return Err(invalid("ambiguous or enclosing path dependency root"));
    }
    Ok(canonical)
}

fn is_glob_path(pattern: &Path) -> bool {
    pattern.iter().any(|part| {
        part.to_str()
            .is_some_and(|part| part.contains(['*', '?', '[']))
    })
}

fn is_excluded(dir: &Path, excludes: &[PathBuf]) -> bool {
    excludes.iter().any(|pattern| exclude_matches(pattern, dir))
}

fn exclude_matches(pattern: &Path, dir: &Path) -> bool {
    if pattern.as_os_str().is_empty() {
        return false;
    }
    if !is_glob_path(pattern) {
        return dir.starts_with(pattern);
    }
    let mut current = Some(dir);
    while let Some(candidate) = current.filter(|path| !path.as_os_str().is_empty()) {
        if glob_matches(pattern, candidate) {
            return true;
        }
        current = candidate.parent();
    }
    false
}

fn glob_matches(pattern: &Path, dir: &Path) -> bool {
    let pattern: Vec<&str> = pattern.iter().filter_map(OsStr::to_str).collect();
    let parts: Vec<&str> = dir.iter().filter_map(OsStr::to_str).collect();
    match_parts(&pattern, &parts)
}

fn match_parts(pattern: &[&str], parts: &[&str]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return parts.is_empty();
    };
    if *first == "**" {
        return (0..=parts.len()).any(|skip| match_parts(rest, &parts[skip..]));
    }
    let Some((part, tail)) = parts.split_first() else {
        return false;
    };
    *part != ".." && component_matches(first, part) && match_parts(rest, tail)
}

fn component_matches(glob: &str, name: &str) -> bool {
    let mut pattern = glob.chars();
    let mut text = name.chars();
    let mut star = None;
    while !text.as_str().is_empty() {
        let token = pattern.next();
        if token == Some('*') {
            star = Some((pattern.clone(), text.clone()));
            continue;
        }
        let c = text.next();
        let matched = match token {
            Some('?') => true,
            Some('[') => {
                let Some((class, rest)) = pattern.as_str().split_once(']') else {
                    return false;
                };
                pattern = rest.chars();
                c.is_some_and(|c| class_matches(class, c))
            }
            literal => literal == c,
        };
        if !matched {
            let Some((suffix, retry)) = &mut star else {
                return false;
            };
            let _ = retry.next();
            pattern = suffix.clone();
            text = retry.clone();
        }
    }
    matches!(pattern.as_str(), "" | "*")
}

fn class_matches(class: &str, c: char) -> bool {
    let negated = class.starts_with('!');
    let mut items = class.strip_prefix('!').unwrap_or(class).chars();
    if items.as_str().is_empty() {
        return false;
    }
    let mut matched = false;
    while let Some(first) = items.next() {
        let mut range = items.clone();
        if range.next() == Some('-')
            && let Some(last) = range.next()
        {
            if last < first {
                return false;
            }
            matched |= (first..=last).contains(&c);
            items = range;
        } else {
            matched |= c == first;
        }
    }
    matched != negated
}

pub(super) fn walk(root: &Path, exclude: &[&Path], out: &mut Vec<PathBuf>) -> Result<()> {
    walk_dir(root, root, exclude, out)
}

fn walk_dir(root: &Path, dir: &Path, exclude: &[&Path], out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in
        fs::read_dir(dir).map_err(|e| CrabinaryError::io_path("read source directory", dir, e))?
    {
        let entry = entry.map_err(io)?;
        let kind = entry.file_type().map_err(io)?;
        let path = entry.path();
        if kind.is_dir() {
            if !(exclude.contains(&path.as_path())
                || dir == root && is_root_ignored(&entry.file_name()))
            {
                walk_dir(root, &path, exclude, out)?;
            }
        } else if kind.is_file() || kind.is_symlink() && path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn is_root_ignored(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| s == ".git" || s == ".outline" || s.starts_with(".crabinary"))
}
