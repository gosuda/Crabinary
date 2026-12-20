use super::packages::Package;
use super::{
    CrabinaryError, LtoMode, PanicStrategy, Path, PlanCommand, ProfileSettings, TomlArena, TomlDoc,
    TomlLimits, TomlNode, WorkspacePlanInput, manifest_err, read_bool, read_string,
};
use crate::plan::lock::is_valid_semver;
use std::collections::{BTreeMap, HashSet};
#[derive(Clone, Debug, Default)]
struct ProfileOptions {
    codegen: BTreeMap<String, String>,
    incremental: Option<bool>,
    opt_level: Option<u8>,
    debug: Option<u8>,
    debug_assertions: Option<bool>,
    overflow_checks: Option<bool>,
}

#[derive(Clone, Debug)]
struct PackageOverride {
    line: usize,
    version: Option<String>,
    options: ProfileOptions,
}

struct ParsedProfile<'a> {
    path: &'a Path,
    line: usize,
    inherits: Option<String>,
    layers: Vec<(&'a Path, ProfileLayer)>,
}

struct ProfileLayer {
    options: ProfileOptions,
    lto: Option<LtoMode>,
    panic: Option<PanicStrategy>,
    build: Option<ProfileOptions>,
    wildcard_pkg: Option<ProfileOptions>,
    pkg_overrides: BTreeMap<String, Vec<PackageOverride>>,
}

fn parse_profiles<'a>(
    path: &'a Path,
    doc: TomlDoc<'_>,
    map: &mut BTreeMap<String, ParsedProfile<'a>>,
) -> Result<(), CrabinaryError> {
    let Some(profiles) = doc.root().get("profile") else {
        return Ok(());
    };
    if !profiles.is_table() {
        return Err(manifest_err(
            path,
            profiles.line(),
            "`[profile]` must be a table".to_owned(),
        ));
    }
    let mut scratch = String::new();
    for entry in profiles.children() {
        let name = entry.key();
        if !super::valid_artifact_name(name) {
            return Err(manifest_err(
                path,
                entry.line(),
                format!("invalid profile name `{name}`"),
            ));
        }
        let layer = parse_one_profile(path, name, entry, &mut scratch)?;
        let profile = map.entry(name.to_owned()).or_insert_with(|| ParsedProfile {
            path,
            line: entry.line(),
            inherits: None,
            layers: Vec::new(),
        });
        if let Some(node) = entry.get("inherits") {
            if matches!(name, "dev" | "release") {
                return Err(manifest_err(
                    path,
                    node.line(),
                    format!("root profile `{name}` cannot set `inherits`"),
                ));
            }
            profile.inherits = Some(read_string(path, node, &mut scratch)?);
            profile.path = path;
            profile.line = node.line();
        }
        profile.layers.push((path, layer));
    }
    Ok(())
}

fn parse_one_profile(
    path: &Path,
    name: &str,
    table: TomlNode<'_>,
    scratch: &mut String,
) -> Result<ProfileLayer, CrabinaryError> {
    if !table.is_table() {
        return Err(manifest_err(
            path,
            table.line(),
            format!("`[profile.{name}]` must be a table"),
        ));
    }
    validate_keys(path, table, false)?;
    let mut parsed = ProfileLayer {
        options: parse_options(path, table, scratch)?,
        lto: table
            .get("lto")
            .map(|n| parse_lto_mode(path, n, scratch))
            .transpose()?,
        panic: table
            .get("panic")
            .map(|n| parse_panic_strategy(path, n, scratch))
            .transpose()?,
        build: table
            .get("build-override")
            .map(|entry| parse_override(path, entry, scratch))
            .transpose()?,
        wildcard_pkg: None,
        pkg_overrides: BTreeMap::new(),
    };
    parse_profile_pkg_overrides(path, name, table, &mut parsed, scratch)?;
    Ok(parsed)
}

fn parse_profile_pkg_overrides(
    path: &Path,
    profile_name: &str,
    table: TomlNode<'_>,
    out: &mut ProfileLayer,
    scratch: &mut String,
) -> Result<(), CrabinaryError> {
    let Some(pkgs) = table.get("package") else {
        return Ok(());
    };
    if !pkgs.is_table() {
        return Err(manifest_err(
            path,
            pkgs.line(),
            format!("`[profile.{profile_name}.package]` must be a table"),
        ));
    }
    for entry in pkgs.children() {
        let ov = parse_override(path, entry, scratch)?;
        if entry.key() == "*" {
            out.wildcard_pkg = Some(ov);
        } else {
            let spec = entry.key();
            let (name, version) = spec
                .split_once(['@', ':'])
                .map_or((spec, None), |(name, version)| (name, Some(version)));
            if !super::valid_artifact_name(name)
                || version.is_some_and(|v| !valid_package_version(v))
            {
                return Err(manifest_err(
                    path,
                    entry.line(),
                    format!("invalid or unsupported profile package spec `{spec}`"),
                ));
            }
            out.pkg_overrides
                .entry(name.to_owned())
                .or_default()
                .push(PackageOverride {
                    line: entry.line(),
                    version: version.map(str::to_owned),
                    options: ov,
                });
        }
    }
    Ok(())
}

fn valid_package_version(version: &str) -> bool {
    if version.split('.').nth(2).is_some() {
        return is_valid_semver(version);
    }
    version.split('.').all(|part| {
        (part.len() == 1 || !part.starts_with('0'))
            && part.bytes().all(|b| b.is_ascii_digit())
            && part.parse::<u64>().is_ok()
    })
}

fn version_parts(version: &str) -> (&str, Option<&str>, Option<&str>) {
    let (base, build) = version
        .split_once('+')
        .map_or((version, None), |(base, build)| (base, Some(build)));
    let (core, pre) = base
        .split_once('-')
        .map_or((base, None), |(core, pre)| (core, Some(pre)));
    (core, pre, build)
}

fn same_version_prefix(left: &str, right: &str) -> bool {
    left.split('.').zip(right.split('.')).all(|(a, b)| a == b)
}

impl PackageOverride {
    fn matches(&self, version: &str) -> bool {
        let Some(spec) = self.version.as_deref() else {
            return true;
        };
        let (core, pre, build) = version_parts(spec);
        let (actual, actual_pre, actual_build) = version_parts(version);
        same_version_prefix(core, actual)
            && (pre.is_none() || pre == actual_pre)
            && (build.is_none() || build == actual_build)
    }
}

fn validate_profile_inheritance(
    profiles: &BTreeMap<String, ParsedProfile<'_>>,
) -> Result<(), CrabinaryError> {
    for (name, profile) in profiles {
        if let Some(target) = &profile.inherits {
            if !builtin_profile(target) && !profiles.contains_key(target) {
                return Err(manifest_err(
                    profile.path,
                    profile.line,
                    format!("profile `{name}` inherits unknown profile `{target}`"),
                ));
            }
        } else if !builtin_profile(name) {
            return Err(manifest_err(
                profile.path,
                profile.line,
                format!("custom profile `{name}` must specify `inherits`"),
            ));
        }
        let mut seen = HashSet::new();
        for ancestor in profile_chain(profiles, name) {
            if !seen.insert(ancestor) {
                return Err(manifest_err(
                    profile.path,
                    profile.line,
                    format!("profile `{name}` has cyclic inheritance"),
                ));
            }
        }
    }
    Ok(())
}

fn builtin_profile(name: &str) -> bool {
    matches!(name, "dev" | "release" | "test" | "bench")
}

fn parse_opt_level(
    path: &Path,
    node: TomlNode<'_>,
    scratch: &mut String,
) -> Result<u8, CrabinaryError> {
    if let Some(n) = node.as_i64() {
        return match u8::try_from(n) {
            Ok(v @ 0..=3) => Ok(v),
            _ => Err(manifest_err(
                path,
                node.line(),
                format!("invalid opt-level {n}"),
            )),
        };
    }
    let s = read_string(path, node, scratch)?;
    match s.as_str() {
        "0" => Ok(0),
        "1" => Ok(1),
        "2" => Ok(2),
        "3" => Ok(3),
        "s" => Ok(b's'),
        "z" => Ok(b'z'),
        _ => Err(manifest_err(
            path,
            node.line(),
            format!("invalid opt-level `{s}`"),
        )),
    }
}

fn parse_debug_level(
    path: &Path,
    node: TomlNode<'_>,
    scratch: &mut String,
) -> Result<u8, CrabinaryError> {
    if let Some(b) = node.as_bool() {
        return Ok(if b { 2 } else { 0 });
    }
    if let Some(n) = node.as_i64() {
        return match u8::try_from(n) {
            Ok(v @ 0..=2) => Ok(v),
            _ => Err(manifest_err(
                path,
                node.line(),
                format!("invalid debug {n}"),
            )),
        };
    }
    let s = read_string(path, node, scratch)?;
    match s.as_str() {
        "none" => Ok(0),
        "line-directives-only" => Ok(3),
        "line-tables-only" => Ok(4),
        "limited" => Ok(1),
        "full" => Ok(2),
        _ => Err(manifest_err(
            path,
            node.line(),
            format!("invalid debug `{s}`"),
        )),
    }
}

fn parse_lto_mode(
    path: &Path,
    node: TomlNode<'_>,
    scratch: &mut String,
) -> Result<LtoMode, CrabinaryError> {
    if let Some(b) = node.as_bool() {
        return Ok(if b { LtoMode::Fat } else { LtoMode::BoolFalse });
    }
    let s = read_string(path, node, scratch)?;
    match s.as_str() {
        "off" => Ok(LtoMode::Off),
        "thin" => Ok(LtoMode::Thin),
        "fat" => Ok(LtoMode::Fat),
        _ => Err(manifest_err(
            path,
            node.line(),
            format!("invalid lto `{s}`"),
        )),
    }
}

fn parse_panic_strategy(
    path: &Path,
    node: TomlNode<'_>,
    scratch: &mut String,
) -> Result<PanicStrategy, CrabinaryError> {
    let s = read_string(path, node, scratch)?;
    match s.as_str() {
        "unwind" => Ok(PanicStrategy::Unwind),
        "abort" => Ok(PanicStrategy::Abort),
        _ => Err(manifest_err(
            path,
            node.line(),
            format!("invalid panic `{s}`"),
        )),
    }
}

fn profile_chain<'a>(
    profiles: &'a BTreeMap<String, ParsedProfile<'_>>,
    start: &'a str,
) -> impl Iterator<Item = &'a str> {
    std::iter::successors(Some(start), move |&name| {
        profiles
            .get(name)
            .and_then(|profile| profile.inherits.as_deref())
            .or(match name {
                "test" => Some("dev"),
                "bench" => Some("release"),
                _ => None,
            })
    })
}

fn apply_options(settings: &mut ProfileSettings, ov: &ProfileOptions) {
    for (key, value) in &ov.codegen {
        settings.codegen.insert(key.clone(), value.clone());
    }
    settings.incremental = ov.incremental.or(settings.incremental);
    if let Some(opt) = ov.opt_level {
        settings.opt_level = opt;
        settings.opt_level_explicit = true;
    }
    if let Some(dbg) = ov.debug {
        settings.debug = dbg;
    }
    if let Some(da) = ov.debug_assertions {
        settings.debug_assertions = da;
    }
    if let Some(oc) = ov.overflow_checks {
        settings.overflow_checks = oc;
    }
}

fn parse_override(
    path: &Path,
    entry: TomlNode<'_>,
    scratch: &mut String,
) -> Result<ProfileOptions, CrabinaryError> {
    validate_keys(path, entry, true)?;
    parse_options(path, entry, scratch)
}

fn parse_options(
    path: &Path,
    entry: TomlNode<'_>,
    scratch: &mut String,
) -> Result<ProfileOptions, CrabinaryError> {
    Ok(ProfileOptions {
        codegen: parse_codegen(path, entry, scratch)?,
        incremental: entry
            .get("incremental")
            .map(|n| read_bool(path, n, "incremental"))
            .transpose()?,
        opt_level: entry
            .get("opt-level")
            .map(|n| parse_opt_level(path, n, scratch))
            .transpose()?,
        debug: entry
            .get("debug")
            .map(|n| parse_debug_level(path, n, scratch))
            .transpose()?,
        debug_assertions: entry
            .get("debug-assertions")
            .map(|n| read_bool(path, n, "debug-assertions"))
            .transpose()?,
        overflow_checks: entry
            .get("overflow-checks")
            .map(|n| read_bool(path, n, "overflow-checks"))
            .transpose()?,
    })
}

fn validate_keys(
    path: &Path,
    table: TomlNode<'_>,
    is_override: bool,
) -> Result<(), CrabinaryError> {
    if !table.is_table() {
        return Err(manifest_err(
            path,
            table.line(),
            "expected profile table".to_owned(),
        ));
    }
    for entry in table.children() {
        if !matches!(
            entry.key(),
            "opt-level"
                | "debug"
                | "debug-assertions"
                | "overflow-checks"
                | "codegen-units"
                | "strip"
                | "split-debuginfo"
                | "rpath"
                | "incremental"
        ) && (is_override
            || !matches!(
                entry.key(),
                "package" | "build-override" | "inherits" | "panic" | "lto"
            ))
        {
            return Err(manifest_err(
                path,
                entry.line(),
                format!("unsupported Cargo profile setting {}", entry.key()),
            ));
        }
    }
    Ok(())
}

pub(super) struct Profiles<'a> {
    layers: Vec<(&'a Path, ProfileLayer)>,
    name: String,
    pub(super) release: bool,
    pub(super) panic: PanicStrategy,
}

impl<'a> Profiles<'a> {
    pub(super) fn parse(
        input: &WorkspacePlanInput<'a>,
        doc: TomlDoc<'_>,
        flags: &mut super::flags::FlagAudit,
        audit: &mut Vec<super::SettingAuditEntry>,
    ) -> Result<Self, CrabinaryError> {
        let path = Path::new("Cargo.toml");
        let mut profiles = BTreeMap::new();
        parse_profiles(path, doc, &mut profiles)?;
        let mut arena = TomlArena::new();
        for &(file, text) in input.config.config_tomls {
            let file = Path::new(file);
            let parsed = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
                .map_err(|err| manifest_err(file, 1, err.to_string()))?;
            flags.inspect_config(parsed.root(), audit);
            parse_profiles(file, parsed, &mut profiles)?;
        }
        validate_profile_inheritance(&profiles)?;
        let test = input.command == PlanCommand::Test;
        let name = input.options.profile.unwrap_or(if input.release {
            "release"
        } else if test {
            "test"
        } else {
            "dev"
        });
        if !builtin_profile(name) && !profiles.contains_key(name) {
            return Err(manifest_err(path, 1, format!("unknown profile {name}")));
        }
        let chain: Vec<_> = profile_chain(&profiles, name).map(str::to_owned).collect();
        let release = chain.last().is_some_and(|p| p == "release");
        let mut layers = Vec::new();
        for name in chain.iter().rev() {
            if let Some(profile) = profiles.remove(name) {
                layers.extend(profile.layers);
            }
        }
        let panic = if test {
            PanicStrategy::Unwind
        } else {
            layers
                .iter()
                .rev()
                .find_map(|(_, layer)| layer.panic)
                .unwrap_or_default()
        };
        Ok(Self {
            layers,
            name: name.to_owned(),
            release,
            panic,
        })
    }

    pub(super) fn for_package(
        &self,
        pkg: &Package,
        host: bool,
    ) -> Result<ProfileSettings, CrabinaryError> {
        let mut settings = ProfileSettings {
            opt_level: if self.release && !host { 3 } else { 0 },
            opt_level_explicit: false,
            debug: if self.release || host { 0 } else { 2 },
            debug_assertions: !self.release,
            overflow_checks: !self.release,
            lto: LtoMode::Unset,
            panic: if host {
                PanicStrategy::Unwind
            } else {
                self.panic
            },
            profile_name: self.name.clone(),
            codegen: BTreeMap::new(),
            incremental: None,
        };
        for (_, layer) in &self.layers {
            apply_options(&mut settings, &layer.options);
            if let Some(lto) = layer.lto {
                settings.lto = lto;
            }
        }
        if host {
            settings.opt_level = 0;
            settings.opt_level_explicit = false;
            for (_, layer) in &self.layers {
                if let Some(ov) = &layer.build {
                    apply_options(&mut settings, ov);
                }
            }
        }
        self.apply_package_overrides(pkg, &mut settings)?;
        Ok(settings)
    }

    fn apply_package_overrides(
        &self,
        pkg: &Package,
        settings: &mut ProfileSettings,
    ) -> Result<(), CrabinaryError> {
        if !pkg.member {
            for (_, layer) in &self.layers {
                if let Some(ov) = &layer.wildcard_pkg {
                    apply_options(settings, ov);
                }
            }
        }
        let mut matched: Option<&PackageOverride> = None;
        for (path, layer) in &self.layers {
            let Some(overrides) = layer.pkg_overrides.get(&pkg.name) else {
                continue;
            };
            for rule in overrides.iter().filter(|rule| rule.matches(&pkg.version)) {
                if matched.is_some_and(|previous| previous.version != rule.version) {
                    return Err(manifest_err(
                        path,
                        rule.line,
                        format!(
                            "multiple profile overrides match {}@{}",
                            pkg.name, pkg.version
                        ),
                    ));
                }
                matched = Some(rule);
                apply_options(settings, &rule.options);
            }
        }
        Ok(())
    }
}
fn parse_codegen(
    path: &Path,
    table: TomlNode<'_>,
    scratch: &mut String,
) -> Result<BTreeMap<String, String>, CrabinaryError> {
    let mut values = BTreeMap::new();
    for node in table.children() {
        let key = node.key();
        let value = match key {
            "codegen-units" => node
                .as_i64()
                .filter(|n| *n > 0)
                .ok_or_else(|| manifest_err(path, node.line(), "invalid codegen-units".to_owned()))?
                .to_string(),
            "rpath" => read_bool(path, node, key)?.to_string(),
            "strip" if node.as_bool().is_some() => if read_bool(path, node, key)? {
                "symbols"
            } else {
                "none"
            }
            .to_owned(),
            "strip" | "split-debuginfo" => read_string(path, node, scratch)?,
            _ => continue,
        };
        values.insert(key.to_owned(), value);
    }
    Ok(values)
}

#[cfg(test)]
mod tests;
