//! Fail-closed registry mapping compiler flags and environment keys to owners and cache-key effects.

/// Architectural owner responsible for interpreting a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingOwner {
    /// Workspace and unit build planner.
    Planner,
    /// Shared generation cache.
    Cache,
    /// Development-mode MIR pass policy selector.
    CodegenPolicy,
    /// DAG scheduler, linker, and test runner.
    Execution,
    /// Versioned `rustc` compiler adapter.
    Adapter,
    /// Language server protocol session supervisor.
    LanguageServer,
}

/// How a setting participates in cache key construction and invalidation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CacheKeyEffect {
    /// Enters [`crate::adapter::UnitId`] hashing.
    UnitId,
    /// Enters [`crate::adapter::ConfigId`] hashing.
    ConfigId,
    /// Affects only diagnostic rendering or output verbosity.
    DiagnosticsOnly,
    /// Affects execution scheduling, output placement, or optional cache admission only.
    ExecutionOnly,
    /// Does not alter compiled outputs or diagnostics.
    None,
}

/// Static ownership and validation record for one recognized compiler flag or environment variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingClassification {
    /// Canonical setting identifier.
    pub name: &'static str,
    /// Owning subsystem.
    pub owner: SettingOwner,
    /// Cache key participation.
    pub cache_key_effect: CacheKeyEffect,
    /// Validation stages that re-verify when this setting changes.
    pub validation_stages: &'static [&'static str],
    /// Regression test name proving invariant enforcement.
    pub regression_test: &'static str,
}

/// Audit entry recorded for each flag or environment setting observed while planning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingAuditEntry {
    /// Raw flag or environment variable name observed by the planner.
    pub raw_setting: String,
    /// Classification entry when recognized, or `None` when fail-closed fallback applies.
    pub classification: Option<&'static SettingClassification>,
}

const FLAG_CFG: SettingClassification = SettingClassification {
    name: "--cfg",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "semantic", "codegen"],
    regression_test: "plan::manifest::tests::rustflags_cfg_changes_config_id",
};

const FLAG_CHECK_CFG: SettingClassification = SettingClassification {
    name: "--check-cfg",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["semantic", "diagnostics"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_EDITION: SettingClassification = SettingClassification {
    name: "--edition",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::UnitId,
    validation_stages: &["plan", "semantic"],
    regression_test: "plan::manifest::tests::aliases_bind_distinct_versions_from_the_owners_lock_edges",
};

const FLAG_CRATE_TYPE: SettingClassification = SettingClassification {
    name: "--crate-type",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::UnitId,
    validation_stages: &["plan", "codegen", "link"],
    regression_test: "plan::manifest::tests::aliases_bind_distinct_versions_from_the_owners_lock_edges",
};

const FLAG_CRATE_NAME: SettingClassification = SettingClassification {
    name: "--crate-name",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::UnitId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_TARGET: SettingClassification = SettingClassification {
    name: "--target",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen", "link"],
    regression_test: "plan::manifest::tests::rustflags_env_target_and_error_paths_fail_closed",
};

const FLAG_EXTERN: SettingClassification = SettingClassification {
    name: "--extern",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::UnitId,
    validation_stages: &["plan", "semantic"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_TEST: SettingClassification = SettingClassification {
    name: "--test",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::UnitId,
    validation_stages: &["plan", "semantic", "test"],
    regression_test: "plan::manifest::tests::never_merges_lib_and_test_units",
};

const FLAG_REMAP_PATH: SettingClassification = SettingClassification {
    name: "--remap-path-prefix",
    owner: SettingOwner::Cache,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["cache", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_LINT: SettingClassification = SettingClassification {
    name: "lint-level",
    owner: SettingOwner::Adapter,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["diagnostics"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_DIAG_FORMAT: SettingClassification = SettingClassification {
    name: "diagnostic-format",
    owner: SettingOwner::Adapter,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["diagnostics"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_SEARCH_OR_LIB: SettingClassification = SettingClassification {
    name: "link-search-or-lib",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "link"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_EMIT_OR_OUT: SettingClassification = SettingClassification {
    name: "emit-or-output",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["execution"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_VERBOSE: SettingClassification = SettingClassification {
    name: "--verbose",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["diagnostics"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_EXPLAIN: SettingClassification = SettingClassification {
    name: "--explain",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::DiagnosticsOnly,
    validation_stages: &["diagnostics"],
    regression_test: "execution::tests::inputs_cases::explain_presentation_flags_never_change_the_saved_key",
};

const FLAG_EXPLAIN_FILE: SettingClassification = SettingClassification {
    name: "--explain-file",
    ..FLAG_EXPLAIN
};

const FLAG_CG_OPT_LEVEL: SettingClassification = SettingClassification {
    name: "-Copt-level",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::manifest::tests::plan_workspace_and_profiles_handle_overrides_and_exclusions",
};

const FLAG_CG_LTO: SettingClassification = SettingClassification {
    name: "-Clto",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen", "link"],
    regression_test: "plan::manifest::tests::distinguishes_lto_false_from_off",
};

const FLAG_CG_PANIC: SettingClassification = SettingClassification {
    name: "-Cpanic",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::manifest::tests::rustflags_cfg_changes_config_id",
};

const FLAG_CG_DEBUG: SettingClassification = SettingClassification {
    name: "-Cdebuginfo",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_CG_CHECKS: SettingClassification = SettingClassification {
    name: "-Cchecks",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_CG_TARGET: SettingClassification = SettingClassification {
    name: "-Ctarget-code",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_CG_LINKER: SettingClassification = SettingClassification {
    name: "-Clink",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "link"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_CG_INSTRUMENT: SettingClassification = SettingClassification {
    name: "-Cinstrument-coverage",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_Z_SANITIZER_OR_COV: SettingClassification = SettingClassification {
    name: "-Zinstrumentation",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const FLAG_Z_ADAPTER: SettingClassification = SettingClassification {
    name: "-Zadapter-opt",
    owner: SettingOwner::Adapter,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["codegen"],
    regression_test: "plan::settings::tests::classifies_known_flags_and_rejects_unknown_flags",
};

const ENV_DEV_POLICY: SettingClassification = SettingClassification {
    name: "CRABINARY_DEV_POLICY",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::manifest::tests::dev_policy_env_overrides_toml_and_rejects_invalid",
};

const ENV_PASS_MASK: SettingClassification = SettingClassification {
    name: "CRABINARY_PASS_MASK",
    owner: SettingOwner::CodegenPolicy,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

const ENV_STORE_DIR: SettingClassification = SettingClassification {
    name: "CRABINARY_STORE_DIR",
    owner: SettingOwner::Cache,
    cache_key_effect: CacheKeyEffect::None,
    validation_stages: &["cache"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

const ENV_STORAGE_POLICY: SettingClassification = SettingClassification {
    name: "CRABINARY_STORAGE_POLICY",
    owner: SettingOwner::Cache,
    cache_key_effect: CacheKeyEffect::ExecutionOnly,
    validation_stages: &["request-admission", "publication"],
    regression_test: "store_policy_and_recovery",
};

const ENV_RUSTFLAGS: SettingClassification = SettingClassification {
    name: "RUSTFLAGS",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "semantic", "codegen"],
    regression_test: "plan::manifest::tests::unclassified_flag_forces_fallback",
};

const ENV_CARGO_BUILD: SettingClassification = SettingClassification {
    name: "CARGO_BUILD_ENV",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

const ENV_PKG_META: SettingClassification = SettingClassification {
    name: "CARGO_PKG_META",
    owner: SettingOwner::Planner,
    cache_key_effect: CacheKeyEffect::UnitId,
    validation_stages: &["plan", "semantic"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

const ENV_EXEC_PATHS: SettingClassification = SettingClassification {
    name: "EXECUTION_PATHS",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "generated-inputs", "execution"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

const ENV_BUILD_JOBS: SettingClassification = SettingClassification {
    name: "CARGO_BUILD_JOBS",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "generated-inputs", "execution"],
    regression_test: "plan::settings::tests::cargo_build_settings_affect_generated_inputs",
};

const ENV_BUILD_DIR: SettingClassification = SettingClassification {
    name: "CARGO_BUILD_BUILD_DIR",
    regression_test: "plan::settings::tests::cargo_build_settings_affect_generated_inputs",
    ..ENV_EXEC_PATHS
};

const ENV_EXEC_DIAG: SettingClassification = SettingClassification {
    name: "EXECUTION_DIAG",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::DiagnosticsOnly,
    validation_stages: &["diagnostics"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

const ENV_POLICY_LOG: SettingClassification = SettingClassification {
    name: "CRABINARY_POLICY_LOG",
    regression_test: "plan::settings::tests::reporting_controls_are_presentation_only",
    ..ENV_EXEC_DIAG
};

const ENV_TOOLCHAIN: SettingClassification = SettingClassification {
    name: "TOOLCHAIN_TOOLS",
    owner: SettingOwner::Execution,
    cache_key_effect: CacheKeyEffect::ConfigId,
    validation_stages: &["plan", "codegen", "link"],
    regression_test: "plan::settings::tests::classifies_known_envs_and_rejects_unknown_envs",
};

/// Classifies a single `rustc`, Cargo or Crabinary flag, returning `None` on unknown flags.
///
/// Any `None` return triggers fail-closed [`crate::adapter::FallbackReason::UnclassifiedFlag`].
#[must_use]
pub fn classify_flag(flag: &str) -> Option<&'static SettingClassification> {
    if flag.is_empty() {
        return None;
    }
    if let Some(rest) = flag
        .strip_prefix("-C")
        .or_else(|| flag.strip_prefix("--codegen="))
    {
        let opt = rest.trim_start();
        if opt.is_empty() {
            return None;
        }
        return classify_codegen_option(opt);
    }
    if let Some(rest) = flag.strip_prefix("-Z") {
        let opt = rest.trim_start();
        return classify_unstable_option(opt);
    }
    classify_standard_flag(flag)
}

/// Classifies a Cargo, Crabinary, or compiler environment variable, returning `None` if unknown.
#[must_use]
pub fn classify_env(key: &str) -> Option<&'static SettingClassification> {
    match key {
        "CRABINARY_DEV_POLICY" => Some(&ENV_DEV_POLICY),
        "CRABINARY_PASS_MASK" => Some(&ENV_PASS_MASK),
        "CRABINARY_STORE_DIR" => Some(&ENV_STORE_DIR),
        "CRABINARY_STORAGE_POLICY" => Some(&ENV_STORAGE_POLICY),
        "CARGO_ENCODED_RUSTFLAGS" | "RUSTFLAGS" | "CARGO_BUILD_RUSTFLAGS" => Some(&ENV_RUSTFLAGS),
        "OPT_LEVEL" | "DEBUG" | "PROFILE" | "OUT_DIR" | "TARGET" | "HOST" | "NUM_JOBS" => {
            Some(&ENV_CARGO_BUILD)
        }
        "CARGO_BUILD_JOBS" => Some(&ENV_BUILD_JOBS),
        "CARGO_BUILD_BUILD_DIR" => Some(&ENV_BUILD_DIR),
        "CARGO_HOME" | "CARGO_TARGET_DIR" | "CARGO_INCREMENTAL" => Some(&ENV_EXEC_PATHS),
        "CRABINARY_POLICY_LOG" => Some(&ENV_POLICY_LOG),
        "RUST_BACKTRACE" | "RUST_LOG" | "CARGO_TERM_COLOR" => Some(&ENV_EXEC_DIAG),
        "RUSTC"
        | "RUSTC_WRAPPER"
        | "RUSTC_WORKSPACE_WRAPPER"
        | "RUSTDOC"
        | "CC"
        | "CXX"
        | "AR"
        | "LD" => Some(&ENV_TOOLCHAIN),
        "CARGO_MANIFEST_DIR"
        | "CARGO_MANIFEST_PATH"
        | "CARGO_MANIFEST_LINKS"
        | "CARGO_CRATE_NAME"
        | "CARGO_BIN_NAME"
        | "CARGO_PKG_NAME"
        | "CARGO_PKG_VERSION"
        | "CARGO_PKG_VERSION_MAJOR"
        | "CARGO_PKG_VERSION_MINOR"
        | "CARGO_PKG_VERSION_PATCH"
        | "CARGO_PKG_VERSION_PRE"
        | "CARGO_PKG_AUTHORS"
        | "CARGO_PKG_DESCRIPTION"
        | "CARGO_PKG_HOMEPAGE"
        | "CARGO_PKG_LICENSE"
        | "CARGO_PKG_LICENSE_FILE"
        | "CARGO_PKG_REPOSITORY"
        | "CARGO_PKG_RUST_VERSION"
        | "CARGO_PKG_README" => Some(&ENV_PKG_META),
        _ if key.starts_with("CARGO_CFG_")
            || key.starts_with("CARGO_FEATURE_")
            || key.starts_with("DEP_") =>
        {
            Some(&ENV_CARGO_BUILD)
        }
        _ if key.starts_with("CARGO_TARGET_") && key.ends_with("_RUSTFLAGS") => {
            Some(&ENV_RUSTFLAGS)
        }
        _ => None,
    }
}

pub(super) fn classify_codegen_option(opt: &str) -> Option<&'static SettingClassification> {
    let name = opt.split('=').next().unwrap_or("");
    match name {
        "opt-level" | "opt_level" => Some(&FLAG_CG_OPT_LEVEL),
        "lto" | "linker-plugin-lto" => Some(&FLAG_CG_LTO),
        "panic" => Some(&FLAG_CG_PANIC),
        "debuginfo" | "strip" | "split-debuginfo" => Some(&FLAG_CG_DEBUG),
        "debug-assertions" | "overflow-checks" => Some(&FLAG_CG_CHECKS),
        "instrument-coverage" | "profile-generate" | "profile-use" => Some(&FLAG_CG_INSTRUMENT),
        "codegen-units"
        | "target-cpu"
        | "target-feature"
        | "embed-bitcode"
        | "relocation-model"
        | "code-model"
        | "force-frame-pointers"
        | "prefer-dynamic"
        | "metadata"
        | "extra-filename"
        | "incremental"
        | "symbol-mangling-version"
        | "no-prepopulate-passes"
        | "passes"
        | "save-temps"
        | "remark" => Some(&FLAG_CG_TARGET),
        "linker" | "link-arg" | "link-args" | "rpath" => Some(&FLAG_CG_LINKER),
        _ => None,
    }
}

fn classify_unstable_option(opt: &str) -> Option<&'static SettingClassification> {
    let name = opt.split('=').next().unwrap_or("");
    match name {
        "sanitizer" | "instrument-coverage" | "coverage-options" => Some(&FLAG_Z_SANITIZER_OR_COV),
        "mir-opt-level" | "ub-checks" | "threads" => Some(&FLAG_Z_ADAPTER),
        _ => None,
    }
}

fn classify_standard_flag(flag: &str) -> Option<&'static SettingClassification> {
    match flag {
        "--test" => Some(&FLAG_TEST),
        "-O" => Some(&FLAG_CG_OPT_LEVEL),
        "-g" => Some(&FLAG_CG_DEBUG),
        "-v" | "--verbose" => Some(&FLAG_VERBOSE),
        "-o" => Some(&FLAG_EMIT_OR_OUT),
        "--explain" | "--explain=full" => Some(&FLAG_EXPLAIN),
        _ if flag.starts_with("-L") || flag.starts_with("-l") => Some(&FLAG_SEARCH_OR_LIB),
        _ if flag.starts_with("-A")
            || flag.starts_with("-W")
            || flag.starts_with("-D")
            || flag.starts_with("-F") =>
        {
            Some(&FLAG_LINT)
        }
        _ => match flag.split_once('=').map_or(flag, |(name, _)| name) {
            "--explain-file" if flag != "--explain-file=" => Some(&FLAG_EXPLAIN_FILE),
            "--cfg" => Some(&FLAG_CFG),
            "--check-cfg" => Some(&FLAG_CHECK_CFG),
            "--edition" => Some(&FLAG_EDITION),
            "--crate-type" => Some(&FLAG_CRATE_TYPE),
            "--crate-name" => Some(&FLAG_CRATE_NAME),
            "--target" => Some(&FLAG_TARGET),
            "--extern" => Some(&FLAG_EXTERN),
            "--remap-path-prefix" => Some(&FLAG_REMAP_PATH),
            "--emit" | "--out-dir" => Some(&FLAG_EMIT_OR_OUT),
            "--error-format" | "--json" | "--color" => Some(&FLAG_DIAG_FORMAT),
            "--allow" | "--warn" | "--deny" | "--forbid" | "--cap-lints" => Some(&FLAG_LINT),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_admission_is_execution_only_not_codegen_policy() {
        let storage = classify_env("CRABINARY_STORAGE_POLICY");
        assert!(storage.is_some_and(|record| {
            record.owner == SettingOwner::Cache
                && record.cache_key_effect == CacheKeyEffect::ExecutionOnly
                && record.validation_stages == ["request-admission", "publication"]
                && record.regression_test == "store_policy_and_recovery"
        }));
        assert_eq!(
            classify_env("CRABINARY_DEV_POLICY").map(|record| record.cache_key_effect),
            Some(CacheKeyEffect::ConfigId)
        );
        assert_eq!(classify_env("CRABINARY_STORAGE_POLICY_EXTRA"), None);
    }

    #[test]
    fn reporting_controls_are_presentation_only() {
        for (name, classification) in [
            ("CRABINARY_POLICY_LOG", classify_env("CRABINARY_POLICY_LOG")),
            ("--explain", classify_flag("--explain")),
            ("--explain=full", classify_flag("--explain=full")),
            ("--explain-file", classify_flag("--explain-file")),
            ("--explain-file=log", classify_flag("--explain-file=log")),
        ] {
            assert_eq!(
                classification.map(|record| (record.owner, record.cache_key_effect)),
                Some((SettingOwner::Execution, CacheKeyEffect::DiagnosticsOnly)),
                "{name}"
            );
        }
        for flag in [
            "--explain=",
            "--explain=brief",
            "--explain-files",
            "--explain-file=",
        ] {
            assert_eq!(classify_flag(flag), None, "{flag}");
        }
        assert_eq!(classify_env("CRABINARY_POLICY_LOGGING"), None);
    }

    #[test]
    fn cargo_build_settings_affect_generated_inputs() {
        for key in ["CARGO_BUILD_JOBS", "CARGO_BUILD_BUILD_DIR"] {
            assert!(
                classify_env(key).is_some_and(|record| {
                    record.owner == SettingOwner::Execution
                        && record.cache_key_effect == CacheKeyEffect::ConfigId
                        && record.validation_stages.contains(&"generated-inputs")
                }),
                "{key}"
            );
        }
        assert_eq!(classify_env("CARGO_BUILD_JOB"), None);
        assert_eq!(classify_env("CARGO_BUILD_BUILD_DIR_EXTRA"), None);
    }

    #[test]
    fn compiler_inputs_are_not_mislabeled_as_verbosity() {
        for flag in [
            "--deny=warnings",
            "--check-cfg=cfg(mode)",
            "--json=artifacts",
        ] {
            assert_eq!(
                classify_flag(flag).map(|c| c.cache_key_effect),
                Some(CacheKeyEffect::ConfigId),
                "{flag}"
            );
        }
        for key in [
            "CARGO_INCREMENTAL",
            "CARGO_TARGET_DIR",
            "CARGO_FEATURE_FAST",
            "CARGO_CFG_UNIX",
        ] {
            assert!(
                classify_env(key).is_some_and(|record| matches!(
                    record.cache_key_effect,
                    CacheKeyEffect::ConfigId | CacheKeyEffect::UnitId
                )),
                "{key}"
            );
        }
    }

    #[test]
    fn classifies_known_flags_and_rejects_unknown_flags() {
        for flag in [
            "--cfg",
            "--cfg=foo",
            "--check-cfg=cfg(foo)",
            "--edition=2024",
            "--crate-type=lib",
            "--crate-name=app",
            "--target=x86_64-unknown-linux-gnu",
            "--extern=std",
            "--test",
            "--remap-path-prefix=/a=/b",
            "-O",
            "-g",
            "-v",
            "--verbose",
            "-L/tmp",
            "-lfoo",
            "--emit=metadata",
            "--out-dir=/tmp",
            "-o",
            "--error-format=json",
            "--json=diagnostic-short",
            "--color=always",
            "-A",
            "-Wwarnings",
            "--deny=warnings",
            "--forbid=unsafe_code",
            "--cap-lints=warn",
            "-Copt-level=2",
            "-Clto=thin",
            "-Cpanic=abort",
            "-Cdebuginfo=2",
            "-Cdebug-assertions=y",
            "-Cinstrument-coverage",
            "-Clinker=clang",
            "-C target-cpu=native",
            "-Zsanitizer=address",
            "-Zmir-opt-level=1",
        ] {
            assert!(classify_flag(flag).is_some(), "expected known flag: {flag}");
        }

        assert_eq!(classify_flag(""), None);
        assert_eq!(classify_flag("-C"), None);
        assert_eq!(classify_flag("-Cunknown-codegen-opt"), None);
        assert_eq!(classify_flag("-Zunknown-unstable-opt"), None);
        assert_eq!(classify_flag("--completely-unknown-flag"), None);
    }

    #[test]
    fn classifies_known_envs_and_rejects_unknown_envs() {
        for key in [
            "CRABINARY_DEV_POLICY",
            "CRABINARY_PASS_MASK",
            "CRABINARY_STORE_DIR",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTFLAGS",
            "CARGO_BUILD_RUSTFLAGS",
            "OPT_LEVEL",
            "DEBUG",
            "PROFILE",
            "OUT_DIR",
            "TARGET",
            "HOST",
            "NUM_JOBS",
            "CARGO_HOME",
            "CARGO_TARGET_DIR",
            "CARGO_INCREMENTAL",
            "RUST_BACKTRACE",
            "RUST_LOG",
            "CARGO_TERM_COLOR",
            "RUSTC",
            "RUSTDOC",
            "CC",
            "CARGO_PKG_NAME",
            "CARGO_PKG_VERSION",
            "CARGO_CFG_UNIX",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
        ] {
            assert!(classify_env(key).is_some(), "expected known env: {key}");
        }
        assert_eq!(classify_env("UNKNOWN_ENV_VAR"), None);
    }
}
