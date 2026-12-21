//! Sans-IO Cargo manifest, workspace, config, and `CRABINARY_DEV_POLICY` build planner.

mod features;
mod flags;
mod graph;
mod lints;
mod packages;
mod profiles;
mod targets;
mod versions;

pub use targets::matches_platform;

use std::path::{Path, PathBuf};

use crate::adapter::{
    CodegenPath, ConfigId, DevPolicyVersion, FallbackReason, PassMask, SavedDisk, SnapshotHash,
    UnitId,
};
use crate::error::CrabinaryError;
use crate::plan::lock::Lockfile;
use crate::plan::settings::{
    SettingAuditEntry, classify_codegen_option, classify_env, classify_flag,
};
use crate::plan::toml::{TomlArena, TomlDoc, TomlLimits, TomlNode, TomlValueKind};

const NATIVE_LINUX_X86_64: &str = "x86_64-unknown-linux-gnu";

/// Cargo `lto` profile mode distinguishing `lto = false` from `lto = "off"` (`SPEC.md` 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LtoMode {
    /// No explicit `lto` setting; uses Cargo's default thin-local behavior.
    Unset,
    /// Explicit `lto = false` (preserves default thin-local behavior, distinct from `"off"`).
    BoolFalse,
    /// Explicit `lto = "off"` (disables thin-local LTO).
    Off,
    /// Explicit `lto = "thin"`.
    Thin,
    /// Explicit `lto = true` or `lto = "fat"`.
    Fat,
}

impl LtoMode {
    const fn tag(self) -> u8 {
        match self {
            Self::Unset => 0,
            Self::BoolFalse => 1,
            Self::Off => 2,
            Self::Thin => 3,
            Self::Fat => 4,
        }
    }

    const fn is_explicit_exclusion(self) -> bool {
        matches!(self, Self::Off | Self::Thin | Self::Fat)
    }
}

/// Cargo panic unwinding strategy for a build unit (`SPEC.md` 5.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PanicStrategy {
    /// Stack unwinding (`panic = "unwind"`, Rust default).
    #[default]
    Unwind,
    /// Immediate process abort (`panic = "abort"`).
    Abort,
}

impl PanicStrategy {
    /// Returns `true` when this strategy aborts on panic.
    #[must_use]
    pub const fn is_abort(self) -> bool {
        matches!(self, Self::Abort)
    }
}

/// Effective Cargo profile settings resolved for one build unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSettings {
    /// Optimization level (`0..=3`, `b's'`, or `b'z'`).
    pub opt_level: u8,
    /// Whether `opt-level` was explicitly set by profile or compiler flags.
    pub opt_level_explicit: bool,
    /// Debug info level (0, 1, 2, or 3/4 for line-directives/tables only).
    pub debug: u8,
    /// Whether `debug_assertions` are enabled.
    pub debug_assertions: bool,
    /// Whether integer `overflow-checks` are enabled.
    pub overflow_checks: bool,
    /// Resolved LTO mode.
    pub lto: LtoMode,
    /// Effective panic strategy (`"unwind"` or `"abort"`).
    pub panic: PanicStrategy,
    /// Active Cargo profile name (`"dev"`, `"test"`, `"release"`, `"bench"`, or custom).
    pub profile_name: String,
    /// Additional rustc -C options from profiles, before the user's rustflags.
    pub codegen: std::collections::BTreeMap<String, String>,
    /// Explicit Cargo incremental request; execution chooses its storage path.
    pub incremental: Option<bool>,
}

impl ProfileSettings {
    /// Returns Cargo's canonical `OPT_LEVEL` string for this profile.
    #[must_use]
    pub const fn opt_level_str(&self) -> &'static str {
        match self.opt_level {
            1 => "1",
            2 => "2",
            3 => "3",
            b's' => "s",
            b'z' => "z",
            _ => "0",
        }
    }

    /// Exact rustc value, preserving the two line-only modes.
    #[must_use]
    pub const fn debug_str(&self) -> &'static str {
        match self.debug {
            1 => "1",
            2 => "2",
            3 => "line-directives-only",
            4 => "line-tables-only",
            _ => "0",
        }
    }
}

/// A non-member dependency discovered by the adapter, never synthesized from a lock entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DependencyManifest<'a> {
    /// Actual manifest path, workspace-relative or absolute for an external tree.
    pub path: &'a str,
    /// Saved Cargo manifest bytes decoded as UTF-8.
    pub text: &'a str,
    /// Exact lockfile origin including the git revision, or None for a path dependency.
    pub source: Option<&'a str>,
}

/// A Cargo command-line target selector. None means all targets of this kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetSelection<'a> {
    /// The package library, including a procedural macro.
    Lib,
    /// One named binary or all binaries.
    Bin(Option<&'a str>),
    /// An integration test, or all testable targets for --tests.
    Test(Option<&'a str>),
    /// One or all examples.
    Example(Option<&'a str>),
    /// One or all benchmarks.
    Bench(Option<&'a str>),
    /// Only documentation tests.
    Doc,
    /// All regular Cargo targets, excluding rustdoc.
    All,
}

/// Inputs supplied by CLI and compiler discovery, not read from process state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanOptions<'a> {
    /// Explicit target filters, or empty for Cargo defaults.
    pub targets: &'a [TargetSelection<'a>],
    /// Compiler cfg facts as individual rustc --print cfg lines for the target.
    pub target_cfg: &'a [&'a str],
    /// Compiler cfg facts for the host. Required for conditional host dependencies.
    pub host_cfg: &'a [&'a str],
    /// Even an explicit native --target prevents forwarding target rustflags to host jobs.
    pub explicit_target: bool,
    /// Custom profile requested by name instead of --release.
    pub profile: Option<&'a str>,
    /// Raw ordered test filters and harness arguments, including ignored-test policy.
    pub test_args: &'a [&'a str],
    /// Compile only; do not request rustdoc execution.
    pub no_run: bool,
    /// Continue running the remaining harnesses after a failing harness.
    pub no_fail_fast: bool,
}

/// Sans-IO configuration files and environment overrides read at the planning boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CargoConfigInputs<'a> {
    /// Ordered (path, TOML) pairs, lowest to highest precedence.
    pub config_tomls: &'a [(&'a str, &'a str)],
    /// Resolved named registries: (manifest registry name, full lock source ID).
    pub registries: &'a [(&'a str, &'a str)],
    /// `CARGO_ENCODED_RUSTFLAGS` value when set.
    pub env_cargo_encoded_rustflags: Option<&'a str>,
    /// `RUSTFLAGS` value when set.
    pub env_rustflags: Option<&'a str>,
    /// `CARGO_BUILD_RUSTFLAGS`, below target-specific settings.
    pub env_build_rustflags: Option<&'a str>,
    /// `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` for the requested triple.
    pub env_target_rustflags: Option<&'a str>,
    /// Explicit policy pass selection; default is all eligible passes.
    pub pass_mask: Option<PassMask>,
    /// Contents of `crabinary.toml` when present on disk.
    pub crabinary_toml: Option<&'a str>,
    /// `CRABINARY_DEV_POLICY` value when set.
    pub env_crabinary_dev_policy: Option<&'a str>,
}

/// Top-level Cargo command requested by the CLI or coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanCommand {
    /// `cargo check`.
    Check,
    /// `cargo build`.
    Build,
    /// `cargo run`.
    Run,
    /// `cargo test`.
    Test,
}

/// Pure sans-IO input bundle describing a saved workspace snapshot and request settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspacePlanInput<'a> {
    /// Digest of the saved workspace files on disk.
    pub snapshot: SavedDisk,
    /// Logical or display workspace root path.
    pub workspace_root: &'a str,
    /// Root `Cargo.toml` contents.
    pub root_manifest_toml: &'a str,
    /// Workspace member `(relative_manifest_path, toml_text)` entries.
    pub member_manifests: &'a [(&'a str, &'a str)],
    /// `Cargo.lock` contents.
    pub lockfile_toml: &'a str,
    /// Discovered non-member path, registry or git manifests, including transitive dependencies.
    pub dependency_manifests: &'a [DependencyManifest<'a>],
    /// Saved regular files in the same path space as the manifests. Include explicit
    /// crate roots, build scripts, src/{lib,main}.rs, src/bin, tests, examples and
    /// benches, with both NAME.rs and NAME/main.rs forms. Never include overlays.
    pub files: &'a [&'a str],
    /// Digest of the compiler, sysroot, and adapter identity supplied by execution.
    pub toolchain: SnapshotHash,
    /// Target, compiler and harness selections.
    pub options: PlanOptions<'a>,
    /// Cargo config files and environment variables.
    pub config: CargoConfigInputs<'a>,
    /// Target triple for target units.
    pub target_triple: &'a str,
    /// Host triple for build scripts and procedural macros.
    pub host_triple: &'a str,
    /// Requested Cargo command.
    pub command: PlanCommand,
    /// Selected `-p` package names; empty selects workspace defaults/members.
    pub package_filter: &'a [&'a str],
    /// Explicitly enabled feature names.
    pub features: &'a [&'a str],
    /// Whether `--all-features` is enabled.
    pub all_features: bool,
    /// Whether `--no-default-features` is enabled.
    pub no_default_features: bool,
    /// Whether `--release` is enabled.
    pub release: bool,
}

impl WorkspacePlanInput<'_> {
    fn separate_target(&self) -> bool {
        self.options.explicit_target || self.target_triple != self.host_triple
    }
}

/// Cargo source target; the same target can have several compilation modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TargetKind {
    /// Library target.
    Lib,
    /// Host procedural macro library.
    ProcMacro,
    /// Application binary.
    Bin,
    /// Standalone integration test.
    IntegrationTest,
    /// Cargo example.
    Example,
    /// Benchmark executable.
    Bench,
    /// Host generator compiled before its owning target.
    BuildScript,
}

impl TargetKind {
    const fn is_lib(self) -> bool {
        matches!(self, Self::Lib | Self::ProcMacro)
    }
}

/// Required compiler invocation and, for tests, runner contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitMode {
    /// Normal compilation without test cfg.
    Normal,
    /// Rustc --test with libtest.
    Harness,
    /// A harness=false test executable; use cfg(test) without --test.
    CustomHarness,
    /// Rustdoc --test, with the package library and development externs.
    DocTest,
}

/// An --extern input. Look up the built artifact by unit ID, not by package name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedExtern {
    /// Crate name visible to the importing crate after Cargo renaming.
    pub name: String,
    /// Resolved producer of the actual artifact path.
    pub unit_id: UnitId,
    /// Source path of the producer, for validation and diagnostics.
    pub crate_root: PathBuf,
}

/// Values observed when running a generator; distinct from its host compilation settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildScriptEnv {
    /// Cargo `OPT_LEVEL` of the package being generated.
    pub opt_level: &'static str,
    /// Cargo DEBUG setting, independent of the generator's debug information.
    pub debug: bool,
    /// Cargo PROFILE: debug or release, including inherited profiles.
    pub profile: &'static str,
    /// TARGET for generated artifacts, not necessarily HOST.
    pub target: String,
    /// `CARGO_ENCODED_RUSTFLAGS` tokens for the generated package.
    pub rustflags: Vec<String>,
}

/// One immutable unit in a resolved workspace build plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedUnit {
    /// Unique identifier for this package, target, role, and configuration.
    pub unit_id: UnitId,
    /// Effective configuration identifier.
    pub config_id: ConfigId,
    /// Cargo package name.
    pub package_name: String,
    /// Exact lockfile origin for an external package.
    pub source: Option<String>,
    /// Owning directory for `CARGO_MANIFEST_DIR` and script/test execution.
    pub manifest_dir: PathBuf,
    /// Native library namespace for DEP_* metadata.
    pub links: Option<String>,
    /// Kind of Cargo target before applying the selected mode.
    pub kind: TargetKind,
    /// Controls compilation and the choice of harness or rustdoc.
    pub mode: UnitMode,
    /// Effective compiler target, including host-only build dependencies.
    pub triple: String,
    /// Cargo target name.
    pub target_name: String,
    /// Path to the crate root source file.
    pub crate_root: PathBuf,
    /// Direct upstream unit dependencies.
    pub deps: Vec<UnitId>,
    /// Only library inputs; build scripts and auxiliary binaries are order-only edges.
    pub externs: Vec<PlannedExtern>,
    /// Inputs to the build script run, present only for build script units.
    pub script_env: Option<BuildScriptEnv>,
    /// Selected code generation path.
    pub codegen_path: CodegenPath,
    /// Whether this unit compiles for the host (`build.rs` or proc-macro).
    pub is_host: bool,
    /// Whether this unit is a test. Use mode to decide whether to pass --test.
    pub is_test: bool,
    /// Cargo package version.
    pub package_version: String,
    /// Rust edition (`"2015"`, `"2018"`, `"2021"`, `"2024"`).
    pub edition: String,
    /// Target crate types (`"lib"`, `"rlib"`, `"bin"`, `"proc-macro"`, `"cdylib"`, `"staticlib"`).
    pub crate_types: Vec<String>,
    /// Active sorted feature names.
    pub features: Vec<String>,
    /// Effective cfg arguments (feature cfgs, test cfg, and user --cfg values), before build script output.
    pub cfg: Vec<String>,
    /// Effective Cargo profile settings.
    pub profile: ProfileSettings,
    /// Effective rustc flags for this unit.
    pub rustflags: Vec<String>,
    /// Build script source path when the owning package declares a custom build script.
    pub build_script_root: Option<PathBuf>,
    /// `OUT_DIR` relative to Cargo's build directory (by default the target directory).
    /// Shared with the generator; empty if absent.
    pub out_dir_rel: String,
    /// Active workspace development policy version.
    pub dev_policy: DevPolicyVersion,
}

/// Resolved acyclic workspace build plan or fail-closed reference fallback marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildPlan {
    /// Command whose requested roots are fixed by this plan.
    pub command: PlanCommand,
    /// Explicit outputs in request order; other units are prerequisites only.
    pub roots: Vec<UnitId>,
    /// Ordered test filters and harness arguments, not part of compilation identity.
    pub test_args: Vec<String>,
    /// Do not execute compiled test binaries.
    pub no_run: bool,
    /// Preserve Cargo's continue-after-failure option.
    pub no_fail_fast: bool,
    /// Ordered build units ready for topological execution.
    pub units: Vec<PlannedUnit>,
    /// Reason when an unsupported Cargo feature or unclassified flag requires reference Cargo.
    pub fallback_reason: Option<FallbackReason>,
    /// Saved disk snapshot digest from the plan input.
    pub snapshot: SavedDisk,
    /// Active development policy version resolved for the workspace.
    pub dev_policy: DevPolicyVersion,
    /// Audit log of all observed flags and environment settings.
    pub settings_audit: Vec<SettingAuditEntry>,
}

/// Resolve a topological plan from saved disk evidence. The caller must enumerate all
/// workspace members (including expanded member globs), discover files and dependency
/// manifests, and supply actual compiler cfg facts. It must validate the saved snapshot
/// again before publishing outputs. A fallback reason forbids extended reuse.
///
/// # Errors
/// Returns a typed error on invalid input, incomplete discovery, unsupported options,
/// ambiguous resolution, a missing selected target, or a dependency cycle.
pub fn plan_from_saved_disk(input: &WorkspacePlanInput<'_>) -> Result<BuildPlan, CrabinaryError> {
    input.plan_with_flag_cfg(input.options.target_cfg)
}

impl WorkspacePlanInput<'_> {
    /// Select rustflags with the initial probe facts, keeping the final cfg for dependencies and linkers.
    ///
    /// # Errors
    /// Returns the same planning errors as `plan_from_saved_disk`.
    pub fn plan_with_flag_cfg(&self, flag_cfg: &[&str]) -> Result<BuildPlan, CrabinaryError> {
        let input = self;
        let mut settings_audit = Vec::new();
        let dev_policy = flags::resolve_dev_policy(input.config, &mut settings_audit)?;
        let mut flags = flags::resolve_and_audit_flags(input, flag_cfg, &mut settings_audit)?;
        let lock = Lockfile::parse(input.lockfile_toml)?;
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(input.root_manifest_toml, TomlLimits::CARGO, &mut arena)
            .map_err(|err| manifest_err(Path::new("Cargo.toml"), 1, err.to_string()))?;
        let profiles = profiles::Profiles::parse(input, doc, &mut flags, &mut settings_audit)?;
        let packages = packages::Packages::parse(input, doc, &lock)?;
        for package in &packages.entries {
            if let Some(lints) = &package.lints {
                flags::audit_flag_tokens(lints, &mut settings_audit, &mut flags);
            }
            flags::audit_flag_tokens(&package.check_cfg, &mut settings_audit, &mut flags);
        }
        let (units, roots) = graph::resolve(input, &packages, &profiles, &flags, dev_policy)?;
        Ok(BuildPlan {
            command: input.command,
            units,
            roots,
            test_args: input
                .options
                .test_args
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
            no_run: input.options.no_run,
            no_fail_fast: input.options.no_fail_fast,
            fallback_reason: flags::compute_workspace_fallback(input, &flags),
            snapshot: input.snapshot,
            dev_policy,
            settings_audit,
        })
    }
}

fn hash_str(hasher: &mut blake3::Hasher, val: &str) {
    hasher.update(&(val.len() as u64).to_le_bytes());
    hasher.update(val.as_bytes());
}

fn read_string(
    path: &Path,
    node: TomlNode<'_>,
    scratch: &mut String,
) -> Result<String, CrabinaryError> {
    node.as_str(scratch)
        .map(str::to_owned)
        .map_err(|err| manifest_err(path, node.line(), format!("{err}")))
}

fn read_bool(path: &Path, node: TomlNode<'_>, field: &str) -> Result<bool, CrabinaryError> {
    node.as_bool()
        .ok_or_else(|| manifest_err(path, node.line(), format!("`{field}` must be a boolean")))
}

fn read_string_array(
    path: &Path,
    node: TomlNode<'_>,
    field: &str,
    scratch: &mut String,
) -> Result<Vec<String>, CrabinaryError> {
    if !node.is_array() {
        return Err(manifest_err(
            path,
            node.line(),
            format!("`{field}` must be an array of strings"),
        ));
    }
    let mut out = Vec::with_capacity(node.len());
    for item in node.children() {
        out.push(read_string(path, item, scratch)?);
    }
    Ok(out)
}

fn valid_artifact_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

fn manifest_err(path: &Path, line: usize, message: String) -> CrabinaryError {
    CrabinaryError::Manifest {
        path: path.to_path_buf(),
        line,
        message,
    }
}

#[cfg(test)]
mod tests;
