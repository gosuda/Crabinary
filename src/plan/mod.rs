//! Sans-IO Cargo manifest, lockfile, TOML 1.1, settings, and build-script planner (`SPEC.md` 2, 4.1).

mod build_script;
mod lock;
mod manifest;
mod settings;
mod toml;

pub use build_script::{BuildDirective, has_rerun_if_changed, parse_build_script_directives};
pub use lock::{LockDep, LockPackage, Lockfile};
pub use manifest::{
    BuildPlan, BuildScriptEnv, CargoConfigInputs, DependencyManifest, LtoMode, PanicStrategy,
    PlanCommand, PlanOptions, PlannedExtern, PlannedUnit, ProfileSettings, TargetKind,
    TargetSelection, UnitMode, WorkspacePlanInput, matches_platform, plan_from_saved_disk,
};
pub use settings::{
    CacheKeyEffect, SettingAuditEntry, SettingClassification, SettingOwner, classify_env,
    classify_flag,
};
pub use toml::{TomlArena, TomlChildren, TomlDoc, TomlLimits, TomlNode, TomlSpan, TomlValueKind};
