use super::targets::matches_platform;
use super::{
    CargoConfigInputs, CodegenPath, CrabinaryError, DevPolicyVersion, FallbackReason,
    NATIVE_LINUX_X86_64, PanicStrategy, PassMask, Path, ProfileSettings, SettingAuditEntry,
    TargetKind, TomlArena, TomlDoc, TomlLimits, TomlNode, TomlValueKind, WorkspacePlanInput,
    classify_codegen_option, classify_env, classify_flag, manifest_err,
};
#[derive(Clone, Copy, Debug, Default)]
struct FlagMask(u8);

impl FlagMask {
    const UNCLASSIFIED: u8 = 1 << 0;
    const OPT_LEVEL_OVERRIDE: u8 = 1 << 1;
    const EXPLICIT_LTO: u8 = 1 << 2;
    const INSTRUMENTATION: u8 = 1 << 3;
    const COMPATIBILITY: u8 = 1 << 4;
    const UNSUPPORTED_CONFIG: u8 = 1 << 5;

    fn set(&mut self, bit: u8) {
        self.0 |= bit;
    }

    const fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

#[derive(Clone, Debug)]
pub(super) struct FlagAudit {
    pub(super) rustflags: Vec<String>,
    pub(super) user_flags_start: usize,
    pub(super) linker: Option<String>,
    pub(super) panic: Option<PanicStrategy>,
    pub(super) cfg: Vec<String>,
    flags: FlagMask,
}

pub(super) fn resolve_dev_policy(
    config: CargoConfigInputs<'_>,
    audit: &mut Vec<SettingAuditEntry>,
) -> Result<DevPolicyVersion, CrabinaryError> {
    let toml_version = match config.crabinary_toml {
        Some(text) => Some(parse_crabinary_toml(text)?),
        None => None,
    };
    if let Some(raw_env) = config.env_crabinary_dev_policy {
        audit.push(SettingAuditEntry {
            raw_setting: format!("CRABINARY_DEV_POLICY={raw_env}"),
            classification: classify_env("CRABINARY_DEV_POLICY"),
        });
        return match raw_env {
            "0" => Ok(DevPolicyVersion::DISABLED),
            "1" => Ok(DevPolicyVersion::V1),
            _ => Err(CrabinaryError::InvalidInput {
                context: "CRABINARY_DEV_POLICY",
                detail: format!("unrecognized dev-policy version `{raw_env}`; expected `0` or `1`"),
            }),
        };
    }
    Ok(toml_version.unwrap_or(DevPolicyVersion::V1))
}

fn parse_crabinary_toml(text: &str) -> Result<DevPolicyVersion, CrabinaryError> {
    let path = Path::new("crabinary.toml");
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
        .map_err(|err| manifest_err(path, 1, format!("{err}")))?;
    let Some(policy) = doc.root().get("dev-policy") else {
        return Ok(DevPolicyVersion::V1);
    };
    if !policy.is_table() {
        return Err(manifest_err(
            path,
            policy.line(),
            "`[dev-policy]` must be a table".to_owned(),
        ));
    }
    let Some(ver_node) = policy.get("version") else {
        return Ok(DevPolicyVersion::V1);
    };
    match ver_node.as_i64() {
        Some(0) => Ok(DevPolicyVersion::DISABLED),
        Some(1) => Ok(DevPolicyVersion::V1),
        Some(other) => Err(manifest_err(
            path,
            ver_node.line(),
            format!("unsupported `[dev-policy] version = {other}`; expected 0 or 1"),
        )),
        None => Err(manifest_err(
            path,
            ver_node.line(),
            "`[dev-policy] version` must be integer 0 or 1".to_owned(),
        )),
    }
}

pub(super) fn resolve_and_audit_flags(
    input: &WorkspacePlanInput<'_>,
    flag_cfg: &[&str],
    audit: &mut Vec<SettingAuditEntry>,
) -> Result<FlagAudit, CrabinaryError> {
    if input.config.pass_mask.is_some() {
        audit.push(SettingAuditEntry {
            raw_setting: "CRABINARY_PASS_MASK".to_owned(),
            classification: classify_env("CRABINARY_PASS_MASK"),
        });
    }
    let mut flags =
        resolve_raw_rustflags(input.config, input.target_triple, Some(flag_cfg), audit)?;
    let linker = config_linker(input.config, input.target_triple, input.options.target_cfg)?;
    let user_flags_start = usize::from(linker.is_some());
    if let Some(selected) = &linker {
        flags.insert(0, format!("-Clinker={selected}"));
    }
    let mut out = FlagAudit {
        rustflags: Vec::new(),
        user_flags_start,
        linker,
        panic: None,
        cfg: Vec::new(),
        flags: FlagMask::default(),
    };
    audit_flag_tokens(&flags, audit, &mut out);
    out.rustflags = flags;
    Ok(out)
}

fn config_linker(
    config: CargoConfigInputs<'_>,
    target_triple: &str,
    cfg: &[&str],
) -> Result<Option<String>, CrabinaryError> {
    let mut arena = TomlArena::new();
    let mut scratch = String::new();
    let mut exact = None;
    let mut conditional: Result<Option<(String, String)>, CrabinaryError> = Ok(None);
    for &(raw_path, text) in config.config_tomls {
        let path = Path::new(raw_path);
        let doc = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
            .map_err(|err| manifest_err(path, 1, format!("{err}")))?;
        if let Some(value) = doc.get_str(&["target", target_triple, "linker"], &mut scratch)? {
            exact = Some(config_program(path, value));
        }
        if exact.is_some() || conditional.is_err() {
            continue;
        }
        let Some(targets) = doc.root().get("target") else {
            continue;
        };
        for target in targets.children() {
            let Some(node) = target.get("linker") else {
                continue;
            };
            let selector = target.key();
            conditional = conditional.and_then(|selected| {
                if !matches_platform(selector, target_triple, cfg)? {
                    return Ok(selected);
                }
                if let Some((other, _)) = &selected
                    && other != selector
                {
                    return Err(CrabinaryError::InvalidInput {
                        context: "target linker",
                        detail: format!("both {other} and {selector} match {target_triple}"),
                    });
                }
                let program = config_program(path, node.as_str(&mut scratch)?);
                Ok(Some((selector.to_owned(), program)))
            });
        }
    }
    if exact.is_some() {
        return Ok(exact);
    }
    conditional.map(|selected| selected.map(|(_, program)| program))
}

impl WorkspacePlanInput<'_> {
    /// Resolve the Cargo rustflags used to probe target cfg before selecting a linker.
    /// Conditional `target.'cfg(..)'` sections are not consulted at this stage.
    ///
    /// # Errors
    /// Returns an error if the selected configuration or flags are invalid.
    pub fn rustflags_for_cfg(&self) -> Result<Vec<String>, CrabinaryError> {
        resolve_raw_rustflags(self.config, self.target_triple, None, &mut Vec::new())
    }

    /// Resolve the Cargo rustflags for the given cfg selectors.
    ///
    /// # Errors
    /// Returns an error if the selected configuration or flags are invalid.
    pub fn rustflags_with_cfg(&self, cfg: &[&str]) -> Result<Vec<String>, CrabinaryError> {
        resolve_raw_rustflags(self.config, self.target_triple, Some(cfg), &mut Vec::new())
    }
}

fn config_program(config_path: &Path, value: &str) -> String {
    let base = config_path.parent().and_then(Path::parent);
    match base {
        Some(base) if value.contains('/') => base.join(value).to_string_lossy().into_owned(),
        _ => value.to_owned(),
    }
}

fn resolve_raw_rustflags(
    config: CargoConfigInputs<'_>,
    target_triple: &str,
    cfg: Option<&[&str]>,
    audit: &mut Vec<SettingAuditEntry>,
) -> Result<Vec<String>, CrabinaryError> {
    if let Some(encoded) = config.env_cargo_encoded_rustflags {
        audit.push(SettingAuditEntry {
            raw_setting: "CARGO_ENCODED_RUSTFLAGS".to_owned(),
            classification: classify_env("CARGO_ENCODED_RUSTFLAGS"),
        });
        if encoded.contains('\0') {
            return Err(CrabinaryError::InvalidInput {
                context: "CARGO_ENCODED_RUSTFLAGS",
                detail: "contains NUL byte".to_owned(),
            });
        }
        if encoded.is_empty() {
            return Ok(Vec::new());
        }
        return Ok(encoded.split('\x1f').map(str::to_owned).collect());
    }
    if let Some(plain) = config.env_rustflags {
        audit.push(SettingAuditEntry {
            raw_setting: "RUSTFLAGS".to_owned(),
            classification: classify_env("RUSTFLAGS"),
        });
        return split_flags(plain).map_err(|detail| CrabinaryError::InvalidInput {
            context: "RUSTFLAGS",
            detail,
        });
    }
    for (key, value) in [
        ("CARGO_BUILD_RUSTFLAGS", config.env_build_rustflags),
        (
            "CARGO_TARGET_<TRIPLE>_RUSTFLAGS",
            config.env_target_rustflags,
        ),
    ] {
        if value.is_some() {
            audit.push(SettingAuditEntry {
                raw_setting: key.to_owned(),
                classification: classify_env(key),
            });
        }
    }
    resolve_config_toml_rustflags(config, target_triple, cfg)
}

#[derive(Clone)]
struct ConfigFlagsValue {
    is_string: bool,
    items: Vec<String>,
}

fn resolve_config_toml_rustflags(
    config: CargoConfigInputs<'_>,
    target_triple: &str,
    cfg: Option<&[&str]>,
) -> Result<Vec<String>, CrabinaryError> {
    let mut build_flags: Option<ConfigFlagsValue> = None;
    let mut target_flags: Option<ConfigFlagsValue> = None;
    let mut arena = TomlArena::new();
    let mut scratch = String::new();

    let mut conditional = std::collections::BTreeMap::new();
    for &(raw_path, text) in config.config_tomls {
        let path = Path::new(raw_path);
        let doc = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
            .map_err(|err| manifest_err(path, 1, format!("{err}")))?;
        let root = doc.root();
        if let Some(node) = root.get("build").and_then(|b| b.get("rustflags")) {
            let val = parse_flags_node(path, "build.rustflags", node, &mut scratch)?;
            merge_flags_value(path, "build.rustflags", &mut build_flags, val)?;
        }
        if let Some(targets) = root.get("target") {
            for target in targets.children() {
                if let Some(node) = target.get("rustflags")
                    && (match cfg {
                        Some(cfg) => matches_platform(target.key(), target_triple, cfg)?,
                        None => target.key() == target_triple,
                    })
                {
                    let slot = if target.key() == target_triple {
                        &mut target_flags
                    } else {
                        conditional.entry(target.key().to_owned()).or_default()
                    };
                    merge_flags_value(
                        path,
                        "target.rustflags",
                        slot,
                        parse_flags_node(path, "target.rustflags", node, &mut scratch)?,
                    )?;
                }
            }
        }
    }
    let env_flags = |text: &str| {
        split_flags(text).map_err(|detail| CrabinaryError::InvalidInput {
            context: "Cargo rustflags",
            detail,
        })
    };
    if let Some(val) = config.env_target_rustflags {
        target_flags = Some(ConfigFlagsValue {
            is_string: true,
            items: env_flags(val)?,
        });
    }
    if target_flags.is_some() || !conditional.is_empty() {
        let mut items = target_flags.map_or_else(Vec::new, |f| f.items);
        for value in conditional.into_values().flatten() {
            items.extend(value.items);
        }
        return Ok(items);
    }
    if let Some(val) = config.env_build_rustflags {
        return env_flags(val);
    }
    Ok(build_flags.map_or_else(Vec::new, |bf| bf.items))
}

fn parse_flags_node(
    path: &Path,
    key: &str,
    node: TomlNode<'_>,
    scratch: &mut String,
) -> Result<ConfigFlagsValue, CrabinaryError> {
    if node.kind() == TomlValueKind::String {
        let text = node
            .as_str(scratch)
            .map_err(|err| manifest_err(path, node.line(), format!("{err}")))?;
        let items = split_flags(text)
            .map_err(|detail| manifest_err(path, node.line(), format!("{key}: {detail}")))?;
        return Ok(ConfigFlagsValue {
            is_string: true,
            items,
        });
    }
    if node.is_array() {
        let mut items = Vec::with_capacity(node.len());
        for child in node.children() {
            let val = child
                .as_str(scratch)
                .map_err(|err| manifest_err(path, child.line(), format!("{key} element: {err}")))?;
            items.push(val.to_owned());
        }
        return Ok(ConfigFlagsValue {
            is_string: false,
            items,
        });
    }
    Err(manifest_err(
        path,
        node.line(),
        format!("`{key}` must be a string or array of strings"),
    ))
}

fn merge_flags_value(
    path: &Path,
    key: &str,
    slot: &mut Option<ConfigFlagsValue>,
    incoming: ConfigFlagsValue,
) -> Result<(), CrabinaryError> {
    let Some(existing) = slot.as_mut() else {
        *slot = Some(incoming);
        return Ok(());
    };
    if existing.is_string != incoming.is_string {
        return Err(manifest_err(
            path,
            1,
            format!("cannot merge string and array `{key}` across config files"),
        ));
    }
    if incoming.is_string {
        *existing = incoming;
    } else {
        existing.items.extend(incoming.items);
    }
    Ok(())
}

fn split_flags(text: &str) -> Result<Vec<String>, String> {
    if text.contains('\0') {
        return Err("contains NUL byte".to_owned());
    }
    Ok(text.split_whitespace().map(str::to_owned).collect())
}

pub(super) fn audit_flag_tokens(
    flags: &[String],
    audit: &mut Vec<SettingAuditEntry>,
    out: &mut FlagAudit,
) {
    let mut idx = 0_usize;
    while idx < flags.len() {
        let flag = &flags[idx];
        if takes_separate_arg(flag) {
            let Some(arg) = flags.get(idx + 1) else {
                out.flags.set(FlagMask::UNCLASSIFIED);
                audit.push(SettingAuditEntry {
                    raw_setting: flag.clone(),
                    classification: None,
                });
                idx += 1;
                continue;
            };
            audit_paired_flag(flag, arg, audit, out);
            idx += 2;
            continue;
        }
        let class = classify_flag(flag);
        if class.is_none() {
            out.flags.set(FlagMask::UNCLASSIFIED);
        }
        inspect_single_flag(flag, out);
        audit.push(SettingAuditEntry {
            raw_setting: flag.clone(),
            classification: class,
        });
        idx += 1;
    }
}

fn takes_separate_arg(flag: &str) -> bool {
    matches!(
        flag,
        "-C" | "--codegen"
            | "-Z"
            | "--cfg"
            | "--check-cfg"
            | "--edition"
            | "--crate-type"
            | "--crate-name"
            | "--target"
            | "--extern"
            | "--remap-path-prefix"
            | "--emit"
            | "--out-dir"
            | "-o"
            | "-L"
            | "-l"
            | "-A"
            | "--allow"
            | "-W"
            | "--warn"
            | "-D"
            | "--deny"
            | "-F"
            | "--forbid"
            | "--cap-lints"
            | "--error-format"
            | "--json"
            | "--color"
    )
}

fn audit_paired_flag(
    flag: &str,
    arg: &str,
    audit: &mut Vec<SettingAuditEntry>,
    out: &mut FlagAudit,
) {
    let combined = format!("{flag} {arg}");
    let codegen = matches!(flag, "-C" | "--codegen");
    let class = if codegen {
        classify_codegen_option(arg)
    } else if flag == "-Z" {
        classify_flag(&combined)
    } else {
        classify_flag(flag)
    };
    if class.is_none() {
        out.flags.set(FlagMask::UNCLASSIFIED);
    }
    if flag == "--cfg" {
        out.cfg.push(arg.to_owned());
    } else if codegen {
        inspect_codegen_arg(arg, out);
    } else if flag == "-Z" {
        inspect_unstable_arg(arg, out);
    }
    audit.push(SettingAuditEntry {
        raw_setting: combined,
        classification: class,
    });
}

fn inspect_single_flag(flag: &str, out: &mut FlagAudit) {
    if let Some(value) = flag.strip_prefix("--cfg=") {
        out.cfg.push(value.to_owned());
    }
    if flag == "-O" {
        out.flags.set(FlagMask::OPT_LEVEL_OVERRIDE);
        return;
    }
    if let Some(rest) = flag
        .strip_prefix("-C")
        .or_else(|| flag.strip_prefix("--codegen="))
    {
        inspect_codegen_arg(rest.trim_start(), out);
    } else if let Some(rest) = flag.strip_prefix("-Z") {
        inspect_unstable_arg(rest.trim_start(), out);
    }
}

fn inspect_codegen_arg(arg: &str, out: &mut FlagAudit) {
    if arg.starts_with("opt-level=") || arg.starts_with("opt_level=") {
        out.flags.set(FlagMask::OPT_LEVEL_OVERRIDE);
    }
    if arg == "lto" || arg.starts_with("lto=") {
        out.flags.set(FlagMask::EXPLICIT_LTO);
    }
    if arg == "instrument-coverage"
        || arg.starts_with("instrument-coverage=")
        || arg == "profile-generate"
        || arg.starts_with("profile-generate=")
        || arg == "profile-use"
        || arg.starts_with("profile-use=")
    {
        out.flags.set(FlagMask::INSTRUMENTATION);
    }
    match arg {
        "panic=abort" => out.panic = Some(PanicStrategy::Abort),
        "panic=unwind" => out.panic = Some(PanicStrategy::Unwind),
        _ if arg.starts_with("passes=")
            || arg == "no-prepopulate-passes"
            || matches!(
                arg.split('=').next(),
                Some("linker" | "link-arg" | "link-args" | "linker-plugin-lto")
            ) =>
        {
            out.flags.set(FlagMask::COMPATIBILITY);
        }
        _ => {}
    }
}

fn inspect_unstable_arg(arg: &str, out: &mut FlagAudit) {
    if arg.starts_with("mir-opt-level=") {
        out.flags.set(FlagMask::COMPATIBILITY);
    }
    if arg.starts_with("sanitizer=")
        || arg.starts_with("coverage-options=")
        || arg == "instrument-coverage"
        || arg.starts_with("instrument-coverage=")
    {
        out.flags.set(FlagMask::INSTRUMENTATION);
    }
}

pub(super) fn compute_workspace_fallback(
    input: &WorkspacePlanInput<'_>,
    flag_audit: &FlagAudit,
) -> Option<FallbackReason> {
    if flag_audit.flags.has(FlagMask::UNCLASSIFIED) {
        return Some(FallbackReason::UnclassifiedFlag);
    }
    if flag_audit.flags.has(FlagMask::UNSUPPORTED_CONFIG) {
        return Some(FallbackReason::UnsupportedCargoFeature);
    }
    if input.target_triple != NATIVE_LINUX_X86_64 || input.host_triple != NATIVE_LINUX_X86_64 {
        return Some(FallbackReason::UnsupportedTarget);
    }
    if flag_audit.flags.has(FlagMask::INSTRUMENTATION) {
        return Some(FallbackReason::InstrumentationEnabled);
    }
    None
}

impl FlagAudit {
    pub(super) fn inspect_config(
        &mut self,
        root: TomlNode<'_>,
        audit: &mut Vec<SettingAuditEntry>,
    ) {
        let mut unsupported = |setting: String| {
            self.flags.set(FlagMask::UNSUPPORTED_CONFIG);
            audit.push(SettingAuditEntry {
                raw_setting: setting,
                classification: None,
            });
        };
        if let Some(build) = root.get("build") {
            for key in build.children().map(TomlNode::key) {
                if !matches!(
                    key,
                    "rustflags" | "jobs" | "target" | "target-dir" | "build-dir"
                ) {
                    unsupported(format!("build.{key}"));
                }
            }
        }
        if let Some(targets) = root.get("target") {
            for target in targets.children() {
                for key in target
                    .children()
                    .map(TomlNode::key)
                    .filter(|key| *key != "rustflags")
                {
                    unsupported(format!("target.{}.{key}", target.key()));
                }
            }
        }
        for key in ["env", "unstable", "paths", "rustdocflags"] {
            if root.get(key).is_some() {
                unsupported(key.to_owned());
            }
        }
    }
    pub(super) fn for_host<'a>(
        &'a self,
        input: &WorkspacePlanInput<'_>,
        host: bool,
    ) -> &'a [String] {
        if host && input.separate_target() {
            &[]
        } else {
            &self.rustflags
        }
    }

    pub(super) fn codegen(
        &self,
        input: &WorkspacePlanInput<'_>,
        policy: DevPolicyVersion,
        target: &super::targets::Target,
        profile: &ProfileSettings,
        host: bool,
        release: bool,
    ) -> CodegenPath {
        let active = !self.for_host(input, host).is_empty();
        let reason = if self.flags.has(FlagMask::UNCLASSIFIED) {
            FallbackReason::UnclassifiedFlag
        } else if self.flags.has(FlagMask::UNSUPPORTED_CONFIG) {
            FallbackReason::UnsupportedCargoFeature
        } else if !policy.is_enabled() {
            FallbackReason::PolicyDisabled
        } else if (if host {
            input.host_triple
        } else {
            input.target_triple
        }) != NATIVE_LINUX_X86_64
        {
            FallbackReason::UnsupportedTarget
        } else if release {
            FallbackReason::ReleaseProfile
        } else if target.kind == TargetKind::BuildScript {
            FallbackReason::HostBuildScript
        } else if target.kind == TargetKind::ProcMacro {
            FallbackReason::HostProcMacro
        } else if target
            .crate_types
            .iter()
            .any(|kind| matches!(kind.as_str(), "cdylib" | "staticlib" | "dylib"))
        {
            FallbackReason::ExternalAbiBoundary
        } else if profile.lto.is_explicit_exclusion()
            || (active && self.flags.has(FlagMask::EXPLICIT_LTO))
        {
            FallbackReason::ExplicitLto
        } else if active && self.flags.has(FlagMask::INSTRUMENTATION) {
            FallbackReason::InstrumentationEnabled
        } else if profile.opt_level_explicit
            || profile.opt_level != 0
            || (active && self.flags.has(FlagMask::OPT_LEVEL_OVERRIDE))
        {
            FallbackReason::UserOptLevelOverride
        } else if active && self.flags.has(FlagMask::COMPATIBILITY) {
            FallbackReason::CompatibilityExclusion
        } else {
            return CodegenPath::DevPolicy {
                version: policy,
                passes: input.config.pass_mask.unwrap_or(PassMask::ALL),
            };
        };
        CodegenPath::Reference(reason)
    }
}
