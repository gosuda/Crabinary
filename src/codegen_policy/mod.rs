//! Deterministic code generation path and MIR pass selection (`SPEC.md` 5.1, 5.2).

use std::env;

use crate::adapter::{CodegenPath, DevPolicyVersion, FallbackReason, PassMask};
use crate::error::CrabinaryError;

mod client;
#[cfg(test)]
mod worker_tests;

pub use client::{AdapterClient, CargoLayout, OverlayInspection, OverlaySyncAck};

/// Supported target triple for the Stage 3 development code generation policy.
pub const SUPPORTED_DEV_POLICY_TARGET: &str = "x86_64-unknown-linux-gnu";

/// Environment variable overriding active Section 5.2 passes for R4 ablation testing.
pub const PASS_MASK_ENV: &str = "CRABINARY_PASS_MASK";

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
    /// Mask covering all recognized Section 5.1 exclusion bits.
    pub const ALL_KNOWN: u8 = Self::OPT_LEVEL_OVERRIDE
        | Self::EXPLICIT_LTO
        | Self::INSTRUMENTATION
        | Self::EXTERNAL_ABI
        | Self::UNCLASSIFIED_FLAG;

    /// Returns `true` when any unrecognized upper bit is set.
    #[must_use]
    pub const fn has_unknown_bits(self) -> bool {
        self.0 & !Self::ALL_KNOWN != 0
    }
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

/// Parses an R4 ablation pass-mask specification, failing closed on unknown bits or tokens.
///
/// Accepts decimal (`"31"`), hexadecimal (`"0x1f"`), binary (`"0b11111"`), or comma-separated
/// pass names (`"PASS_A,PASS_B"` or `"A,C,E"`, `"ALL"`, `"NONE"`).
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] if `spec` is empty, malformed, or sets bits outside
/// [`PassMask::ALL`].
pub fn parse_pass_mask(spec: &str) -> Result<PassMask, CrabinaryError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(CrabinaryError::InvalidInput {
            context: "codegen_policy::parse_pass_mask",
            detail: "CRABINARY_PASS_MASK cannot be empty".to_owned(),
        });
    }

    if let Some(raw) = parse_numeric_u8(trimmed)? {
        return PassMask::from_bits(raw).ok_or_else(|| CrabinaryError::InvalidInput {
            context: "codegen_policy::parse_pass_mask",
            detail: format!("unknown pass mask bits in `{trimmed}` (valid range 0..32)"),
        });
    }

    let mut mask = PassMask::NONE;
    for part in trimmed.split(',') {
        let token = part.trim();
        let flag = match token.to_ascii_uppercase().as_str() {
            "NONE" | "0" => PassMask::NONE,
            "ALL" => PassMask::ALL,
            "A" | "PASS_A" => PassMask::PASS_A,
            "B" | "PASS_B" => PassMask::PASS_B,
            "C" | "PASS_C" => PassMask::PASS_C,
            "D" | "PASS_D" => PassMask::PASS_D,
            "E" | "PASS_E" => PassMask::PASS_E,
            _ => {
                return Err(CrabinaryError::InvalidInput {
                    context: "codegen_policy::parse_pass_mask",
                    detail: format!("unrecognized pass token `{token}`"),
                });
            }
        };
        mask = mask.union(flag);
    }
    Ok(mask)
}

fn parse_numeric_u8(trimmed: &str) -> Result<Option<u8>, CrabinaryError> {
    let (digits, radix) = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        (hex, 16)
    } else if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        (bin, 2)
    } else if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        (trimmed, 10)
    } else {
        return Ok(None);
    };

    if digits.is_empty() {
        return Err(CrabinaryError::InvalidInput {
            context: "codegen_policy::parse_pass_mask",
            detail: format!("missing digits in numeric pass mask `{trimmed}`"),
        });
    }
    u8::from_str_radix(digits, radix)
        .map(Some)
        .map_err(|_| CrabinaryError::InvalidInput {
            context: "codegen_policy::parse_pass_mask",
            detail: format!("pass mask `{trimmed}` exceeds 8-bit mask range"),
        })
}

/// Selects [`CodegenPath::DevPolicy`] or [`CodegenPath::Reference`] using an explicit pass mask.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] if `input.exclusions` contains unknown bits or
/// `input.requested_version` is an unrecognized policy version.
pub fn select_codegen_path_with_mask(
    input: &PolicySelectionInput,
    ablation_mask: Option<PassMask>,
) -> Result<CodegenPath, CrabinaryError> {
    if input.exclusions.has_unknown_bits() {
        return Err(CrabinaryError::InvalidInput {
            context: "codegen_policy::select_codegen_path",
            detail: format!("unknown exclusion bits 0x{:02x}", input.exclusions.0),
        });
    }

    if input.requested_version == DevPolicyVersion::DISABLED {
        return Ok(CodegenPath::Reference(FallbackReason::PolicyDisabled));
    }
    if input.requested_version != DevPolicyVersion::V1 {
        return Err(CrabinaryError::InvalidInput {
            context: "codegen_policy::select_codegen_path",
            detail: format!(
                "unsupported dev-policy version {}",
                input.requested_version.0
            ),
        });
    }

    if let Some(reason) = fallback_reason_for_unit(input) {
        return Ok(CodegenPath::Reference(reason));
    }

    let passes = ablation_mask.unwrap_or(PassMask::ALL);
    Ok(CodegenPath::DevPolicy {
        version: DevPolicyVersion::V1,
        passes,
    })
}

fn fallback_reason_for_unit(input: &PolicySelectionInput) -> Option<FallbackReason> {
    if input.target_triple != SUPPORTED_DEV_POLICY_TARGET {
        return Some(FallbackReason::UnsupportedTarget);
    }
    if input.profile == ProfileKind::Release {
        return Some(FallbackReason::ReleaseProfile);
    }
    match input.role {
        UnitRole::BuildScript => return Some(FallbackReason::HostBuildScript),
        UnitRole::ProcMacro => return Some(FallbackReason::HostProcMacro),
        UnitRole::Library | UnitRole::Binary | UnitRole::Test | UnitRole::Example => {}
    }

    let bits = input.exclusions.0;
    if bits & PolicyExclusions::OPT_LEVEL_OVERRIDE != 0 {
        return Some(FallbackReason::UserOptLevelOverride);
    }
    if bits & PolicyExclusions::EXPLICIT_LTO != 0 {
        return Some(FallbackReason::ExplicitLto);
    }
    if bits & PolicyExclusions::INSTRUMENTATION != 0 {
        return Some(FallbackReason::InstrumentationEnabled);
    }
    if bits & PolicyExclusions::EXTERNAL_ABI != 0 {
        return Some(FallbackReason::ExternalAbiBoundary);
    }
    if bits & PolicyExclusions::UNCLASSIFIED_FLAG != 0 {
        return Some(FallbackReason::UnclassifiedFlag);
    }
    None
}

/// Selects [`CodegenPath::DevPolicy`] or [`CodegenPath::Reference`] with an explicit reason.
///
/// Reads `CRABINARY_PASS_MASK` when set to support Section 9.1 `R4` pass ablation.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] on unknown exclusion bits, unknown policy versions, or
/// malformed/unknown `CRABINARY_PASS_MASK` bits.
pub fn select_codegen_path(input: &PolicySelectionInput) -> Result<CodegenPath, CrabinaryError> {
    let ablation_mask = match env::var(PASS_MASK_ENV) {
        Ok(raw) => Some(parse_pass_mask(&raw)?),
        Err(env::VarError::NotPresent) => None,
        Err(env::VarError::NotUnicode(_)) => {
            return Err(CrabinaryError::InvalidInput {
                context: "codegen_policy::select_codegen_path",
                detail: "CRABINARY_PASS_MASK is not valid UTF-8".to_owned(),
            });
        }
    };
    select_codegen_path_with_mask(input, ablation_mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eligible_input() -> PolicySelectionInput {
        PolicySelectionInput {
            target_triple: SUPPORTED_DEV_POLICY_TARGET.to_owned(),
            profile: ProfileKind::Dev,
            role: UnitRole::Library,
            exclusions: PolicyExclusions::default(),
            requested_version: DevPolicyVersion::V1,
        }
    }

    #[test]
    fn eligible_dev_and_test_units_select_v1_all_passes() {
        for profile in [ProfileKind::Dev, ProfileKind::Test] {
            for role in [
                UnitRole::Library,
                UnitRole::Binary,
                UnitRole::Test,
                UnitRole::Example,
            ] {
                let mut input = eligible_input();
                input.profile = profile;
                input.role = role;
                assert_eq!(
                    select_codegen_path_with_mask(&input, None).unwrap(),
                    CodegenPath::DevPolicy {
                        version: DevPolicyVersion::V1,
                        passes: PassMask::ALL,
                    }
                );
            }
        }
    }

    #[test]
    fn exclusions_target_release_and_host_roles_fall_back_with_exact_reason() {
        let mut disabled = eligible_input();
        disabled.requested_version = DevPolicyVersion::DISABLED;
        assert_eq!(
            select_codegen_path_with_mask(&disabled, None).unwrap(),
            CodegenPath::Reference(FallbackReason::PolicyDisabled)
        );

        let mut foreign = eligible_input();
        foreign.target_triple = "aarch64-unknown-linux-gnu".to_owned();
        assert_eq!(
            select_codegen_path_with_mask(&foreign, None).unwrap(),
            CodegenPath::Reference(FallbackReason::UnsupportedTarget)
        );

        let mut release = eligible_input();
        release.profile = ProfileKind::Release;
        assert_eq!(
            select_codegen_path_with_mask(&release, None).unwrap(),
            CodegenPath::Reference(FallbackReason::ReleaseProfile)
        );

        let mut build_script = eligible_input();
        build_script.role = UnitRole::BuildScript;
        assert_eq!(
            select_codegen_path_with_mask(&build_script, None).unwrap(),
            CodegenPath::Reference(FallbackReason::HostBuildScript)
        );

        let mut proc_macro = eligible_input();
        proc_macro.role = UnitRole::ProcMacro;
        assert_eq!(
            select_codegen_path_with_mask(&proc_macro, None).unwrap(),
            CodegenPath::Reference(FallbackReason::HostProcMacro)
        );

        let cases = [
            (
                PolicyExclusions::OPT_LEVEL_OVERRIDE,
                FallbackReason::UserOptLevelOverride,
            ),
            (PolicyExclusions::EXPLICIT_LTO, FallbackReason::ExplicitLto),
            (
                PolicyExclusions::INSTRUMENTATION,
                FallbackReason::InstrumentationEnabled,
            ),
            (
                PolicyExclusions::EXTERNAL_ABI,
                FallbackReason::ExternalAbiBoundary,
            ),
            (
                PolicyExclusions::UNCLASSIFIED_FLAG,
                FallbackReason::UnclassifiedFlag,
            ),
        ];
        for (bit, expected) in cases {
            let mut input = eligible_input();
            input.exclusions = PolicyExclusions(bit);
            assert_eq!(
                select_codegen_path_with_mask(&input, None).unwrap(),
                CodegenPath::Reference(expected)
            );
        }
    }

    #[test]
    fn unknown_exclusion_bits_and_unknown_policy_version_fail_closed() {
        let mut bad_excl = eligible_input();
        bad_excl.exclusions = PolicyExclusions(1 << 5);
        assert!(matches!(
            select_codegen_path_with_mask(&bad_excl, None),
            Err(CrabinaryError::InvalidInput { .. })
        ));

        let mut bad_ver = eligible_input();
        bad_ver.requested_version = DevPolicyVersion(99);
        assert!(matches!(
            select_codegen_path_with_mask(&bad_ver, None),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }

    #[test]
    fn pass_mask_parser_handles_r4_ablation_and_rejects_unknown_bits() {
        assert_eq!(parse_pass_mask("31").unwrap(), PassMask::ALL);
        assert_eq!(parse_pass_mask("0x1f").unwrap(), PassMask::ALL);
        assert_eq!(parse_pass_mask("0b10101").unwrap().bits(), 0b10101);
        assert_eq!(parse_pass_mask("0").unwrap(), PassMask::NONE);
        assert_eq!(parse_pass_mask("none").unwrap(), PassMask::NONE);
        assert_eq!(parse_pass_mask("all").unwrap(), PassMask::ALL);
        assert_eq!(
            parse_pass_mask("PASS_A, B, pass_e").unwrap(),
            PassMask::PASS_A
                .union(PassMask::PASS_B)
                .union(PassMask::PASS_E)
        );

        let ablated = select_codegen_path_with_mask(
            &eligible_input(),
            Some(parse_pass_mask("A,C,D,E").unwrap()),
        )
        .unwrap();
        assert_eq!(
            ablated,
            CodegenPath::DevPolicy {
                version: DevPolicyVersion::V1,
                passes: PassMask::ALL.without(PassMask::PASS_B),
            }
        );

        for invalid in ["", "   ", "32", "0x20", "0b100000", "256", "0x", "PASS_Z"] {
            assert!(
                matches!(
                    parse_pass_mask(invalid),
                    Err(CrabinaryError::InvalidInput { .. })
                ),
                "expected InvalidInput for `{invalid}`"
            );
        }
    }
}
