//! Sans-IO Cargo manifest, lockfile, and directive build planner (`SPEC.md` 2, 4.1).

use std::path::PathBuf;

use crate::adapter::{CodegenPath, ConfigId, FallbackReason, UnitId};
use crate::error::CrabinaryError;

/// One immutable unit in a resolved workspace build plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedUnit {
    /// Unique identifier for this package, target, role, and configuration.
    pub unit_id: UnitId,
    /// Effective configuration identifier.
    pub config_id: ConfigId,
    /// Cargo package name.
    pub package_name: String,
    /// Cargo target name.
    pub target_name: String,
    /// Path to the crate root source file.
    pub crate_root: PathBuf,
    /// Direct upstream unit dependencies.
    pub deps: Vec<UnitId>,
    /// Selected code generation path.
    pub codegen_path: CodegenPath,
    /// Whether this unit compiles for the host (`build.rs` or proc-macro).
    pub is_host: bool,
    /// Whether this unit compiles with `--test`.
    pub is_test: bool,
}

/// Resolved acyclic workspace build plan or fail-closed reference fallback marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildPlan {
    /// Ordered build units ready for topological execution.
    pub units: Vec<PlannedUnit>,
    /// Reason when an unsupported Cargo feature requires the reference Cargo plan.
    pub fallback_reason: Option<FallbackReason>,
}

/// Parses normalized manifest and lockfile text into a [`BuildPlan`].
///
/// # Errors
///
/// Returns [`CrabinaryError::Unimplemented`] until Wave 1 lands the sans-IO planner.
pub fn plan_workspace(
    _manifest_toml: &str,
    _lockfile_toml: &str,
) -> Result<BuildPlan, CrabinaryError> {
    Err(CrabinaryError::Unimplemented("plan::plan_workspace"))
}
