//! Deterministic code generation path and MIR pass selection (`SPEC.md` 5.1, 5.2).

use crate::adapter::{CodegenPath, DevPolicyVersion};
use crate::error::CrabinaryError;

/// Cargo profile class governing development-policy eligibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProfileKind {
    /// Development or debug profile.
    Dev,
    /// Test profile.
    Test,
    /// Release profile.
    Release,
}

/// Target role of a build unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitRole {
    /// Ordinary library target.
    Library,
    /// Ordinary binary target.
    Binary,
    /// Unit or integration test harness.
    Test,
    /// Example target.
    Example,
    /// Host `build.rs` executable.
    BuildScript,
    /// Host procedural-macro library.
    ProcMacro,
}

/// Bitmask of Section 5.1 exclusion conditions blocking the development policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PolicyExclusions(pub u8);

impl PolicyExclusions {
    /// User set an explicit `opt-level` override.
    pub const OPT_LEVEL_OVERRIDE: u8 = 1 << 0;
    /// Explicit link-time optimization is active.
    pub const EXPLICIT_LTO: u8 = 1 << 1;
    /// Coverage instrumentation or a sanitizer is enabled.
    pub const INSTRUMENTATION: u8 = 1 << 2;
    /// Unit exposes an excluded external ABI boundary.
    pub const EXTERNAL_ABI: u8 = 1 << 3;
    /// An unclassified compiler flag was supplied.
    pub const UNCLASSIFIED_FLAG: u8 = 1 << 4;
}

/// Normalized inputs used to select a [`CodegenPath`] before emitting metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicySelectionInput {
    /// Resolved target triple.
    pub target_triple: String,
    /// Active profile class.
    pub profile: ProfileKind,
    /// Unit role.
    pub role: UnitRole,
    /// Exclusion flags set for the unit.
    pub exclusions: PolicyExclusions,
    /// Requested development policy version.
    pub requested_version: DevPolicyVersion,
}

/// Selects [`CodegenPath::DevPolicy`] or [`CodegenPath::Reference`] with an explicit reason.
///
/// # Errors
///
/// Returns [`CrabinaryError::Unimplemented`] until Wave 1 implements policy selection.
pub fn select_codegen_path(_input: &PolicySelectionInput) -> Result<CodegenPath, CrabinaryError> {
    Err(CrabinaryError::Unimplemented(
        "codegen_policy::select_codegen_path",
    ))
}
