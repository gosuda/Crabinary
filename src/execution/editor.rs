use super::dag::{Build, Product, Products};
use super::inputs::{self, EnvVars, Options};
use super::policy::AdmittedPolicy;
use super::stored::Environment;
use super::{
    CliCommand, CliRequest, GenerationStore, Result, SavedDisk, SnapshotHash, WorkspaceTrust,
    default_store_dir, invalid, io, permit, stored, text, workspace_root_for,
};
use crate::adapter::{DepReadKind, UnitId};
use crate::cache::{GenerationLease, remap_from_logical, remap_to_logical};
use crate::codegen_policy::SUPPORTED_DEV_POLICY_TARGET;
use crate::plan::{
    BuildPlan, CargoConfigInputs, PlanCommand, PlanOptions, PlannedExtern, PlannedUnit, TargetKind,
    TargetSelection, TomlArena, TomlDoc, TomlLimits, UnitMode, WorkspacePlanInput,
    plan_from_saved_disk,
};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnalysisPurpose {
    Target,
    Actions,
    References,
    Rename,
}

type ConsumerInvocation = (Vec<String>, Environment);

#[derive(Default)]
pub(crate) struct EditorScope {
    pub(crate) environment: Environment,
    pub(crate) variants: Vec<Vec<String>>,
    pub(crate) consumers: Vec<ConsumerInvocation>,
    pub(crate) owners: Vec<ConsumerInvocation>,
    pub(crate) withhold_actions: bool,
    metadata: Option<SavedMetadata>,
}

struct SavedMetadata {
    _lock: File,
    products: Products,
    root: PathBuf,
    build_dir: PathBuf,
}

impl EditorScope {
    pub(crate) fn metadata_matches(
        &self,
        mut matches: impl FnMut(&Path, Option<SnapshotHash>) -> bool,
    ) -> bool {
        let Some(saved) = &self.metadata else {
            return true;
        };
        for lease in saved.products.values().filter_map(|p| p.lease.as_ref()) {
            for entry in &lease.manifest().read_log {
                if !matches!(
                    entry.kind,
                    DepReadKind::SourceFile | DepReadKind::IncludedFile | DepReadKind::AbsentFile
                ) {
                    continue;
                }
                let path = remap_from_logical(entry.key, &saved.root, &saved.build_dir);
                if !matches(&path, entry.value_hash) {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Default)]
struct AdditionalTargets {
    variants: Vec<Vec<String>>,
    consumers: Vec<UnitId>,
    owners: Vec<UnitId>,
}

pub(crate) fn editor_inputs(
    root: &Path,
    path: &Path,
    trust: &WorkspaceTrust,
    purpose: AnalysisPurpose,
) -> Result<(Vec<String>, EditorScope)> {
    let path = root.join(path);
    if !path.starts_with(root)
        || path.components().any(|c| c == Component::ParentDir)
        || path.extension().is_none_or(|ext| ext != "rs")
    {
        return Err(invalid("editor source is outside the Rust workspace"));
    }
    let Some(dir) = package_dir(root, &path)? else {
        return Ok((standalone(root, &path)?, EditorScope::default()));
    };
    let mut request = CliRequest {
        command: CliCommand::Check,
        workspace_root: dir.to_path_buf(),
        args: vec!["--offline".into(), "--all-targets".into()],
        trust: trust.clone(),
    };
    if matches!(
        purpose,
        AnalysisPurpose::Rename | AnalysisPurpose::References | AnalysisPurpose::Actions
    ) {
        request.args.push("--workspace".into());
    }
    let workspace = workspace_root_for(&request)?;
    if !workspace.starts_with(root) {
        return Err(invalid("Cargo workspace outside editor root"));
    }
    let env = EnvVars::read()?;
    if let Some(inputs) = local_plan_inputs(&workspace, dir, purpose)? {
        let plan = plan_local(&workspace, &inputs, &env, PlanCommand::Check, &inputs.names)?;
        let (unit, mut targets) = selected(&plan, &workspace, &path, purpose)?;
        let mut owners: Vec<ConsumerInvocation> = Vec::new();
        let mut withhold_actions = false;
        let mut primary_args: Option<Vec<String>> = None;
        if purpose == AnalysisPurpose::Actions {
            match arguments(&workspace, unit) {
                Ok(primary) => {
                    let trusted = trust.is_trusted();
                    let (mut converted, mut failed) =
                        pure_owners(&plan, &targets.owners, |owner| {
                            local_invocation(&workspace, owner, trusted)
                        });
                    let (extra, test_owners, test_failed) = local_test_targets(
                        &workspace,
                        &inputs,
                        &env,
                        unit,
                        &primary,
                        &targets.variants,
                        trusted,
                    );
                    failed |= test_failed;
                    targets.variants.extend(extra);
                    let (original, original_owners, original_failed) =
                        original_local_contexts(&OriginalLocalContext {
                            root: &workspace,
                            path: &path,
                            inputs: &inputs,
                            env: &env,
                            unit,
                            primary: &primary,
                            existing: &targets.variants,
                            trust,
                        });
                    failed |= original_failed;
                    targets.variants.extend(original);
                    append_invocations(&mut converted, original_owners);
                    append_invocations(&mut converted, test_owners);
                    owners = converted;
                    withhold_actions = failed;
                    primary_args = Some(primary);
                }
                Err(_) => withhold_actions = true,
            }
        }
        if unit.deps.is_empty() && targets.consumers.is_empty() {
            let args = match primary_args {
                Some(args) => args,
                None => arguments(&workspace, unit)?,
            };
            return Ok((
                args,
                EditorScope {
                    environment: if trust.is_trusted() {
                        compiler_environment(&workspace, unit, &Environment::new())?
                    } else {
                        Environment::new()
                    },
                    variants: targets.variants,
                    owners,
                    withhold_actions,
                    ..EditorScope::default()
                },
            ));
        }
        if !targets.consumers.is_empty() && !trust.is_trusted() {
            return Err(invalid("consumer metadata requires a trusted workspace"));
        }
    }
    saved_inputs(&request, &path, purpose)
}

fn package_dir<'a>(root: &Path, path: &'a Path) -> Result<Option<&'a Path>> {
    for dir in path.ancestors().skip(1).take_while(|p| p.starts_with(root)) {
        if dir.join("Cargo.toml").try_exists().map_err(io)? {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

fn standalone(root: &Path, path: &Path) -> Result<Vec<String>> {
    let mut source = path.to_path_buf();
    for dir in path.ancestors().skip(1).take_while(|p| p.starts_with(root)) {
        let lib = dir.join("lib.rs");
        let main = dir.join("main.rs");
        if lib == path || main == path {
            break;
        }
        match (lib.is_file(), main.is_file()) {
            (true, true) => return Err(invalid("ambiguous standalone crate")),
            (true, false) => source = lib,
            (false, true) => source = main,
            (false, false) => continue,
        }
        break;
    }
    let kind = if source.ends_with("main.rs") {
        "bin"
    } else {
        "lib"
    };
    let name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid standalone crate name"))?;
    Ok(vec![
        text(&source)?.to_owned(),
        "--edition=2024".into(),
        format!("--crate-name={}", name.replace('-', "_")),
        format!("--crate-type={kind}"),
    ])
}

fn local_configs(root: &Path) -> Result<Option<Vec<(PathBuf, String)>>> {
    let home = std::env::var_os("CARGO_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|dir| PathBuf::from(dir).join(".cargo"))
        });
    let mut configs = Vec::new();
    for dir in root.ancestors().map(|p| p.join(".cargo")).chain(home) {
        for name in ["config", "config.toml"] {
            let path = dir.join(name);
            if !path.try_exists().map_err(io)? {
                continue;
            }
            if configs.iter().any(|(seen, _)| seen == &path) {
                break;
            }
            let source = fs::read_to_string(&path).map_err(io)?;
            let mut arena = TomlArena::new();
            let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
            if ["include", "target", "env"]
                .iter()
                .any(|key| doc.root().get(key).is_some())
            {
                return Ok(None);
            }
            configs.push((path, source));
            break;
        }
    }
    Ok(Some(configs))
}

fn workspace_names(manifest: &str, members: &[(&str, &str)]) -> Result<Vec<String>> {
    let mut arena = TomlArena::new();
    let mut scratch = String::new();
    let mut names = Vec::with_capacity(members.len() + 1);
    for source in std::iter::once(manifest).chain(members.iter().map(|&(_, s)| s)) {
        let doc = TomlDoc::parse_into(source, TomlLimits::CARGO, &mut arena)?;
        if let Some(name) = doc.get_str(&["package", "name"], &mut scratch)? {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn local_owner(dir: &Path) -> Result<Option<String>> {
    let source = fs::read_to_string(dir.join("Cargo.toml")).map_err(io)?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
    if [
        "target",
        "dependencies",
        "dev-dependencies",
        "build-dependencies",
    ]
    .iter()
    .any(|key| {
        doc.root()
            .get(key)
            .is_some_and(|section| !section.is_table() || section.children().next().is_some())
    }) {
        return Ok(None);
    }
    let mut scratch = String::new();
    let package = doc
        .get_str(&["package", "name"], &mut scratch)?
        .ok_or_else(|| invalid("no owning Cargo package"))?;
    Ok(Some(package.to_owned()))
}

pub(crate) fn editor_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    inputs::walk(root, &[&root.join("target")], &mut paths)?;
    Ok(paths)
}

struct LocalPlanInputs {
    configs: Vec<(PathBuf, String)>,
    files: Vec<String>,
    manifest: String,
    members: Vec<(PathBuf, String)>,
    names: Vec<String>,
    package: String,
}

#[cfg(test)]
fn local_plan(
    root: &Path,
    dir: &Path,
    env: &EnvVars,
    purpose: AnalysisPurpose,
) -> Result<Option<BuildPlan>> {
    let Some(inputs) = local_plan_inputs(root, dir, purpose)? else {
        return Ok(None);
    };
    Ok(Some(plan_local(
        root,
        &inputs,
        env,
        PlanCommand::Check,
        &inputs.names,
    )?))
}

fn local_plan_inputs(
    root: &Path,
    dir: &Path,
    purpose: AnalysisPurpose,
) -> Result<Option<LocalPlanInputs>> {
    let Some(package) = local_owner(dir)? else {
        return Ok(None);
    };
    let Some(configs) = local_configs(dir)? else {
        return Ok(None);
    };
    let paths = editor_files(root)?;
    let mut files = Vec::with_capacity(paths.len());
    let mut manifests = BTreeMap::new();
    for path in &paths {
        let rel = path
            .strip_prefix(root)
            .map_err(|_| invalid("foreign source"))?;
        files.push(text(rel)?.to_owned());
        if rel.ends_with("Cargo.toml")
            && let Some(dir) = rel.parent()
        {
            manifests.insert(dir.to_path_buf(), path.clone());
        }
    }
    let manifest = fs::read_to_string(root.join("Cargo.toml")).map_err(io)?;
    let mut members = Vec::new();
    let dirs = inputs::package_dirs(root, &manifest, &manifests)?;
    if matches!(
        purpose,
        AnalysisPurpose::Rename | AnalysisPurpose::References | AnalysisPurpose::Actions
    ) && !dirs.dependencies.is_empty()
    {
        return Ok(None);
    }
    for dir in &dirs.members {
        if !dir.as_os_str().is_empty() {
            let rel = dir.join("Cargo.toml");
            let contents = fs::read_to_string(root.join(&rel)).map_err(io)?;
            members.push((rel, contents));
        }
    }
    let names = if matches!(
        purpose,
        AnalysisPurpose::Rename | AnalysisPurpose::References | AnalysisPurpose::Actions
    ) && !members.is_empty()
    {
        let member_texts: Vec<_> = members
            .iter()
            .map(|(path, source)| Ok((text(path)?, source.as_str())))
            .collect::<Result<Vec<_>>>()?;
        workspace_names(&manifest, &member_texts)?
    } else {
        vec![package.clone()]
    };
    Ok(Some(LocalPlanInputs {
        configs,
        files,
        manifest,
        members,
        names,
        package,
    }))
}

fn plan_local(
    root: &Path,
    inputs: &LocalPlanInputs,
    env: &EnvVars,
    command: PlanCommand,
    packages: &[String],
) -> Result<BuildPlan> {
    let configs = inputs
        .configs
        .iter()
        .rev()
        .map(|(path, source)| Ok((text(path)?, source.as_str())))
        .collect::<Result<Vec<_>>>()?;
    let members = inputs
        .members
        .iter()
        .map(|(path, source)| Ok((text(path)?, source.as_str())))
        .collect::<Result<Vec<_>>>()?;
    let packages: Vec<_> = packages.iter().map(String::as_str).collect();
    let files: Vec<_> = inputs.files.iter().map(String::as_str).collect();
    plan_from_saved_disk(&WorkspacePlanInput {
        snapshot: SavedDisk(SnapshotHash::hash_bytes(inputs.manifest.as_bytes())),
        workspace_root: text(root)?,
        root_manifest_toml: &inputs.manifest,
        member_manifests: &members,
        lockfile_toml: "",
        dependency_manifests: &[],
        files: &files,
        toolchain: SnapshotHash::hash_bytes(stored::TOOL.as_bytes()),
        options: PlanOptions {
            targets: &[TargetSelection::All],
            ..PlanOptions::default()
        },
        config: CargoConfigInputs {
            config_tomls: &configs,
            env_cargo_encoded_rustflags: env.encoded_rustflags.as_deref(),
            env_rustflags: env.rustflags.as_deref(),
            env_build_rustflags: env.build_rustflags.as_deref(),
            env_target_rustflags: env.target_rustflags.as_deref(),
            ..CargoConfigInputs::default()
        },
        target_triple: SUPPORTED_DEV_POLICY_TARGET,
        host_triple: SUPPORTED_DEV_POLICY_TARGET,
        command,
        package_filter: &packages,
        features: &[],
        all_features: false,
        no_default_features: false,
        release: false,
    })
}

fn local_invocation(root: &Path, unit: &PlannedUnit, trusted: bool) -> Result<ConsumerInvocation> {
    let environment = if trusted {
        compiler_environment(root, unit, &Environment::new())?
    } else {
        Environment::new()
    };
    Ok((arguments(root, unit)?, environment))
}

fn local_test_targets(
    root: &Path,
    inputs: &LocalPlanInputs,
    env: &EnvVars,
    unit: &PlannedUnit,
    primary: &[String],
    existing: &[Vec<String>],
    trusted: bool,
) -> (Vec<Vec<String>>, Vec<ConsumerInvocation>, bool) {
    let Ok(test_plan) = plan_local(root, inputs, env, PlanCommand::Test, &inputs.names) else {
        return (Vec::new(), Vec::new(), true);
    };
    let (variants, failed) = match test_variants(&test_plan, root, unit, primary, existing) {
        Ok(variants) => (variants, false),
        Err(_) => (Vec::new(), true),
    };
    let (owners, owner_failed) =
        pure_owners(&test_plan, &owner_candidates(&test_plan, unit), |owner| {
            local_invocation(root, owner, trusted)
        });
    (variants, owners, failed || owner_failed)
}

struct OriginalLocalContext<'a> {
    root: &'a Path,
    path: &'a Path,
    inputs: &'a LocalPlanInputs,
    env: &'a EnvVars,
    unit: &'a PlannedUnit,
    primary: &'a [String],
    existing: &'a [Vec<String>],
    trust: &'a WorkspaceTrust,
}

fn original_check_variants(
    plan: &BuildPlan,
    root: &Path,
    path: &Path,
    unit: &PlannedUnit,
    primary: &[String],
    existing: &[Vec<String>],
) -> Result<(Vec<Vec<String>>, Vec<UnitId>)> {
    let (orig_unit, targets) = selected(plan, root, path, AnalysisPurpose::Actions)?;
    if !same_target(unit, orig_unit)
        || unit.profile.panic != orig_unit.profile.panic
        || !same_externs(&unit.externs, &orig_unit.externs)
    {
        return Err(invalid("original package context differs"));
    }
    let mut variants = Vec::new();
    let candidates = std::iter::once(arguments(root, orig_unit)?).chain(targets.variants);
    for args in candidates {
        if args != primary && !existing.contains(&args) && !variants.contains(&args) {
            variants.push(args);
        }
    }
    Ok((variants, targets.owners))
}

fn original_local_test_context(
    context: &OriginalLocalContext<'_>,
    packages: &[String],
    collected: &[Vec<String>],
) -> (Vec<Vec<String>>, Vec<ConsumerInvocation>, bool) {
    let Ok(test_plan) = plan_local(
        context.root,
        context.inputs,
        context.env,
        PlanCommand::Test,
        packages,
    ) else {
        return (Vec::new(), Vec::new(), true);
    };
    let mut combined: Vec<Vec<String>> = context.existing.to_vec();
    combined.extend(collected.iter().cloned());
    let (variants, mut failed) = match test_variants(
        &test_plan,
        context.root,
        context.unit,
        context.primary,
        &combined,
    ) {
        Ok(variants) => (variants, false),
        Err(_) => (Vec::new(), true),
    };
    let trusted = context.trust.is_trusted();
    let (owners, owner_failed) = pure_owners(
        &test_plan,
        &owner_candidates(&test_plan, context.unit),
        |owner| local_invocation(context.root, owner, trusted),
    );
    failed |= owner_failed;
    (variants, owners, failed)
}

fn original_local_contexts(
    context: &OriginalLocalContext<'_>,
) -> (Vec<Vec<String>>, Vec<ConsumerInvocation>, bool) {
    if context.inputs.names.len() == 1 && context.inputs.names[0] == context.inputs.package {
        return (Vec::new(), Vec::new(), false);
    }
    let packages = std::slice::from_ref(&context.inputs.package);
    let Ok(check_plan) = plan_local(
        context.root,
        context.inputs,
        context.env,
        PlanCommand::Check,
        packages,
    ) else {
        return (Vec::new(), Vec::new(), true);
    };
    let Ok((mut variants, owner_ids)) = original_check_variants(
        &check_plan,
        context.root,
        context.path,
        context.unit,
        context.primary,
        context.existing,
    ) else {
        return (Vec::new(), Vec::new(), true);
    };
    let trusted = context.trust.is_trusted();
    let (mut owners, mut failed) = pure_owners(&check_plan, &owner_ids, |owner| {
        local_invocation(context.root, owner, trusted)
    });
    let (test_variants_list, test_owners, test_failed) =
        original_local_test_context(context, packages, &variants);
    failed |= test_failed;
    variants.extend(test_variants_list);
    append_invocations(&mut owners, test_owners);
    (variants, owners, failed)
}

fn selected<'a>(
    plan: &'a BuildPlan,
    root: &Path,
    path: &Path,
    purpose: AnalysisPurpose,
) -> Result<(&'a PlannedUnit, AdditionalTargets)> {
    let unit = owning_target(plan, root, path)?;
    let mut targets = AdditionalTargets::default();
    if purpose == AnalysisPurpose::Target {
        return Ok((unit, targets));
    }
    let mut library = None;
    for variant in plan
        .units
        .iter()
        .filter(|u| u.crate_root == unit.crate_root)
    {
        if variant.profile.panic != unit.profile.panic
            || variant.is_host
            || variant.manifest_dir != unit.manifest_dir
            || variant.target_name != unit.target_name
            || variant.kind != unit.kind
            || variant.build_script_root.is_some()
            || variant.externs != unit.externs
            || variant.rustflags.iter().any(|arg| changes_crate(arg))
        {
            return Err(invalid(
                "incompatible compiler settings for reference search",
            ));
        }
        if variant.unit_id != unit.unit_id {
            targets.variants.push(arguments(root, variant)?);
        }
        if variant.kind == TargetKind::Lib && variant.mode == UnitMode::Normal {
            library = Some(variant.unit_id);
        }
    }
    if purpose == AnalysisPurpose::Actions {
        targets.owners = owner_candidates(plan, unit);
        return Ok((unit, targets));
    }
    for other in &plan.units {
        if other.crate_root == unit.crate_root || !shares_scope(plan, unit, other) {
            continue;
        }
        if purpose != AnalysisPurpose::References
            || !unit.deps.is_empty()
            || !binary_consumer(other, unit, library)
        {
            return Err(invalid("unsupported reference consumer"));
        }
        targets.consumers.push(other.unit_id);
    }
    Ok((unit, targets))
}

fn owner_candidates(plan: &BuildPlan, unit: &PlannedUnit) -> Vec<UnitId> {
    plan.units
        .iter()
        .filter(|other| {
            plan.roots.contains(&other.unit_id)
                && !other.is_host
                && other.build_script_root.is_none()
                && other.mode != UnitMode::DocTest
                && other.crate_root != unit.crate_root
                && other.unit_id != unit.unit_id
        })
        .map(|other| other.unit_id)
        .collect()
}

fn same_target(unit: &PlannedUnit, other: &PlannedUnit) -> bool {
    unit.crate_root == other.crate_root
        && unit.manifest_dir == other.manifest_dir
        && unit.target_name == other.target_name
        && unit.kind == other.kind
}

fn test_variants(
    plan: &BuildPlan,
    root: &Path,
    unit: &PlannedUnit,
    primary: &[String],
    existing: &[Vec<String>],
) -> Result<Vec<Vec<String>>> {
    let mut variants = Vec::new();
    for other in &plan.units {
        if other.is_host
            || other.build_script_root.is_some()
            || other.mode == UnitMode::DocTest
            || !same_target(unit, other)
        {
            continue;
        }
        if !same_externs(&unit.externs, &other.externs) {
            return Err(invalid("test variant dependencies differ"));
        }
        let args = arguments(root, other)?;
        if args == primary || existing.contains(&args) || variants.contains(&args) {
            continue;
        }
        variants.push(args);
    }
    Ok(variants)
}

fn same_externs(left: &[PlannedExtern], right: &[PlannedExtern]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            a.name == b.name && a.crate_root == b.crate_root && a.unit_id == b.unit_id
        })
}

fn same_owner_target(left: &PlannedUnit, right: &PlannedUnit) -> bool {
    same_target(left, right) && left.mode == right.mode
}

fn pure_owners<F>(
    plan: &BuildPlan,
    owners: &[UnitId],
    mut convert: F,
) -> (Vec<ConsumerInvocation>, bool)
where
    F: FnMut(&PlannedUnit) -> Result<ConsumerInvocation>,
{
    let mut converted = Vec::new();
    let mut failed = false;
    for owner in owners {
        let Some(unit) = plan.units.iter().find(|unit| &unit.unit_id == owner) else {
            failed = true;
            continue;
        };
        match convert(unit) {
            Ok(invocation) => converted.push(invocation),
            Err(_) => failed = true,
        }
    }
    (converted, failed)
}

fn append_invocations(target: &mut Vec<ConsumerInvocation>, entries: Vec<ConsumerInvocation>) {
    for entry in entries {
        if !target.contains(&entry) {
            target.push(entry);
        }
    }
}

fn saved_test_plan(
    options: &Options,
    request: &CliRequest,
    adapter: &Path,
    unit: &PlannedUnit,
    primary: &[String],
    existing: &[Vec<String>],
) -> (Option<BuildPlan>, Vec<Vec<String>>, bool) {
    let test_request = CliRequest {
        command: CliCommand::Test,
        workspace_root: request.workspace_root.clone(),
        args: request.args.clone(),
        trust: request.trust.clone(),
    };
    let Ok((test_plan, ..)) = options.plan(&test_request, adapter) else {
        return (None, Vec::new(), true);
    };
    match test_variants(&test_plan, &options.root, unit, primary, existing) {
        Ok(variants) => (Some(test_plan), variants, false),
        Err(_) => (Some(test_plan), Vec::new(), true),
    }
}

struct SavedOriginalContext<'a> {
    options: &'a Options<'a>,
    request: &'a CliRequest,
    adapter: &'a Path,
    unit: &'a PlannedUnit,
    primary: &'a [String],
    existing: &'a [Vec<String>],
    path: &'a Path,
}

struct SavedPackageContext {
    plan: BuildPlan,
    owners: Vec<UnitId>,
    config_env: Environment,
}

fn saved_original_variants(
    context: &SavedOriginalContext<'_>,
) -> (Vec<Vec<String>>, Vec<SavedPackageContext>, bool) {
    let options = context.options;
    let request = context.request;
    let unit = context.unit;
    let selected_package = request.args.iter().any(|arg| {
        arg.as_str() == "-p" || arg.as_str() == "--package" || arg.starts_with("--package=")
    });
    if selected_package {
        return (Vec::new(), Vec::new(), true);
    }
    let mut args: Vec<String> = request
        .args
        .iter()
        .filter(|arg| arg.as_str() != "--workspace")
        .cloned()
        .collect();
    args.push("-p".into());
    args.push(unit.package_name.clone());
    let check_request = CliRequest {
        command: CliCommand::Check,
        workspace_root: request.workspace_root.clone(),
        args: args.clone(),
        trust: request.trust.clone(),
    };
    let Ok(original_options) = Options::parse(&check_request) else {
        return (Vec::new(), Vec::new(), true);
    };
    let Ok((check_plan, _, _, check_env)) = original_options.plan(&check_request, context.adapter)
    else {
        return (Vec::new(), Vec::new(), true);
    };
    let Ok((mut variants, check_owners)) = original_check_variants(
        &check_plan,
        &options.root,
        context.path,
        unit,
        context.primary,
        context.existing,
    ) else {
        return (Vec::new(), Vec::new(), true);
    };
    let test_request = CliRequest {
        command: CliCommand::Test,
        workspace_root: request.workspace_root.clone(),
        args: args.clone(),
        trust: request.trust.clone(),
    };
    let Ok((test_plan, _, _, test_env)) = original_options.plan(&test_request, context.adapter)
    else {
        return (Vec::new(), Vec::new(), true);
    };
    let Ok((test_unit, test_targets)) = selected(
        &test_plan,
        &options.root,
        context.path,
        AnalysisPurpose::Actions,
    ) else {
        return (Vec::new(), Vec::new(), true);
    };
    if !same_target(unit, test_unit) {
        return (Vec::new(), Vec::new(), true);
    }
    let mut contexts = vec![SavedPackageContext {
        plan: check_plan,
        owners: check_owners,
        config_env: check_env,
    }];
    let mut combined: Vec<Vec<String>> = context.existing.to_vec();
    combined.extend(variants.iter().cloned());
    match test_variants(&test_plan, &options.root, unit, context.primary, &combined) {
        Ok(extra) => {
            variants.extend(extra);
            contexts.push(SavedPackageContext {
                plan: test_plan,
                owners: test_targets.owners,
                config_env: test_env,
            });
            (variants, contexts, false)
        }
        Err(_) => (Vec::new(), Vec::new(), true),
    }
}

impl Options<'_> {
    fn saved_action_variants(
        &self,
        request: &CliRequest,
        adapter: &Path,
        unit: &PlannedUnit,
        primary: &[String],
        existing: &mut Vec<Vec<String>>,
        path: &Path,
    ) -> (Option<BuildPlan>, Vec<SavedPackageContext>, bool) {
        let (extra_plan, extra, failed) =
            saved_test_plan(self, request, adapter, unit, primary, existing);
        existing.extend(extra);
        let mut withhold_actions = failed;
        let (original, contexts, original_failed) =
            saved_original_variants(&SavedOriginalContext {
                options: self,
                request,
                adapter,
                unit,
                primary,
                existing,
                path,
            });
        existing.extend(original);
        withhold_actions |= original_failed;
        (extra_plan, contexts, withhold_actions)
    }
}

fn owner_without_externs(plan: &BuildPlan, owner: &UnitId) -> bool {
    plan.units
        .iter()
        .find(|candidate| &candidate.unit_id == owner)
        .is_some_and(|candidate| candidate.externs.is_empty())
}

fn owners_without_externs(
    plan: &BuildPlan,
    owners: &[UnitId],
    test_plan: Option<&BuildPlan>,
    unit: &PlannedUnit,
) -> bool {
    for owner in owners {
        if !owner_without_externs(plan, owner) {
            return false;
        }
    }
    if let Some(test_plan) = test_plan {
        for owner in owner_candidates(test_plan, unit) {
            if !owner_without_externs(test_plan, &owner) {
                return false;
            }
        }
    }
    true
}

fn saved_pure_owners(
    plan: &BuildPlan,
    owners: &[UnitId],
    test_plan: Option<&BuildPlan>,
    unit: &PlannedUnit,
    root: &Path,
    config_env: &Environment,
) -> (Vec<ConsumerInvocation>, bool) {
    let mut convert = |owner: &PlannedUnit| -> Result<ConsumerInvocation> {
        if !owner.externs.is_empty() {
            return Err(invalid("owner metadata unavailable"));
        }
        Ok((
            arguments(root, owner)?,
            compiler_environment(root, owner, config_env)?,
        ))
    };
    let (mut converted, mut failed) = pure_owners(plan, owners, &mut convert);
    if let Some(test_plan) = test_plan {
        let (test_converted, test_failed) =
            pure_owners(test_plan, &owner_candidates(test_plan, unit), &mut convert);
        failed |= test_failed;
        append_invocations(&mut converted, test_converted);
    }
    (converted, failed)
}

fn saved_package_pure_owners(
    contexts: &[SavedPackageContext],
    root: &Path,
) -> (Vec<ConsumerInvocation>, bool) {
    let mut converted = Vec::new();
    let mut failed = false;
    for context in contexts {
        let mut convert = |owner: &PlannedUnit| -> Result<ConsumerInvocation> {
            if !owner.externs.is_empty() {
                return Err(invalid("package owner metadata unavailable"));
            }
            Ok((
                arguments(root, owner)?,
                compiler_environment(root, owner, &context.config_env)?,
            ))
        };
        let (context_converted, context_failed) =
            pure_owners(&context.plan, &context.owners, &mut convert);
        failed |= context_failed;
        append_invocations(&mut converted, context_converted);
    }
    (converted, failed)
}

struct SavedPureScopeInputs<'a> {
    plan: &'a BuildPlan,
    owners: &'a [UnitId],
    test_plan: Option<&'a BuildPlan>,
    unit: &'a PlannedUnit,
    root: &'a Path,
    config_env: &'a Environment,
    package_contexts: &'a [SavedPackageContext],
    args: Vec<String>,
    environment: Environment,
    variants: Vec<Vec<String>>,
    withhold_actions: bool,
}

fn saved_pure_scope(inputs: SavedPureScopeInputs<'_>) -> (Vec<String>, EditorScope) {
    let (mut converted, failed) = saved_pure_owners(
        inputs.plan,
        inputs.owners,
        inputs.test_plan,
        inputs.unit,
        inputs.root,
        inputs.config_env,
    );
    let (package_converted, package_failed) =
        saved_package_pure_owners(inputs.package_contexts, inputs.root);
    append_invocations(&mut converted, package_converted);
    (
        inputs.args,
        EditorScope {
            environment: inputs.environment,
            variants: inputs.variants,
            owners: converted,
            withhold_actions: inputs.withhold_actions | failed | package_failed,
            ..EditorScope::default()
        },
    )
}

fn corresponding_product_suffix(
    build: &Build<'_>,
    products: &Products,
    context: &SavedPackageContext,
    owner: &PlannedUnit,
) -> Result<Vec<String>> {
    let mut mapped = Vec::with_capacity(owner.externs.len());
    for ext in &owner.externs {
        let ext_unit = context
            .plan
            .units
            .iter()
            .find(|unit| unit.unit_id == ext.unit_id)
            .ok_or_else(|| invalid("package owner extern missing"))?;
        let mut candidates = build.plan.units.iter().filter(|unit| {
            products.contains_key(&unit.unit_id) && same_owner_target(unit, ext_unit)
        });
        let Some(candidate) = candidates.next() else {
            return Err(invalid("package owner extern metadata unproved"));
        };
        if candidates.next().is_some() {
            return Err(invalid("package owner extern metadata ambiguous"));
        }
        mapped.push((ext.name.clone(), candidate.unit_id));
    }
    let mut needed = HashSet::new();
    let mut pending: Vec<_> = mapped.iter().map(|(_, id)| *id).collect();
    while let Some(id) = pending.pop() {
        if needed.insert(id) {
            pending.extend(build.unit(id).externs.iter().map(|ext| ext.unit_id));
        }
    }
    let mut args = Vec::new();
    for unit in &build.plan.units {
        if !needed.contains(&unit.unit_id) {
            continue;
        }
        let product = products
            .get(&unit.unit_id)
            .ok_or_else(|| invalid("missing corresponding product"))?;
        let dir = product
            .path
            .parent()
            .ok_or_else(|| invalid("missing corresponding product directory"))?;
        args.push(format!("-Ldependency={}", text(dir)?));
    }
    for (name, id) in &mapped {
        let product = products
            .get(id)
            .ok_or_else(|| invalid("missing corresponding product"))?;
        let path = text(&product.path)?;
        args.push(format!("--extern={}={path}", name.replace('-', "_")));
    }
    Ok(args)
}

fn package_owner_invocation(
    build: &Build<'_>,
    products: &Products,
    context: &SavedPackageContext,
    owner_id: UnitId,
) -> Result<ConsumerInvocation> {
    let unit = context
        .plan
        .units
        .iter()
        .find(|unit| unit.unit_id == owner_id)
        .ok_or_else(|| invalid("package owner missing"))?;
    let mut args = arguments(build.root, unit)?;
    if !unit.externs.is_empty() {
        args.extend(corresponding_product_suffix(
            build, products, context, unit,
        )?);
    }
    let environment = compiler_environment(build.root, unit, &context.config_env)?;
    Ok((args, environment))
}

fn saved_package_owner_invocations(
    build: &Build<'_>,
    products: &Products,
    contexts: &[SavedPackageContext],
) -> (Vec<ConsumerInvocation>, bool) {
    let mut invocations = Vec::new();
    let mut failed = false;
    for context in contexts {
        for owner_id in &context.owners {
            match package_owner_invocation(build, products, context, *owner_id) {
                Ok(invocation) => {
                    if !invocations.contains(&invocation) {
                        invocations.push(invocation);
                    }
                }
                Err(_) => failed = true,
            }
        }
    }
    (invocations, failed)
}

fn dependency_lease_reads_edited(
    build: &Build<'_>,
    products: &Products,
    path: &Path,
    primary_id: UnitId,
) -> bool {
    let edited_canonical = fs::canonicalize(path).ok();
    let primary = build
        .plan
        .units
        .iter()
        .find(|unit| unit.unit_id == primary_id);
    products.iter().any(|(unit_id, product)| {
        let Some(lease) = product.lease.as_ref() else {
            return false;
        };
        let covered = primary.is_some_and(|selected| {
            build
                .plan
                .units
                .iter()
                .find(|unit| unit.unit_id == *unit_id)
                .is_some_and(|entry| same_target(entry, selected))
        });
        !covered && lease_reads_edited(build, lease, path, edited_canonical.as_deref())
    })
}

fn lease_reads_edited(
    build: &Build<'_>,
    lease: &GenerationLease,
    edited: &Path,
    edited_canonical: Option<&Path>,
) -> bool {
    lease.manifest().read_log.iter().any(|entry| {
        matches!(
            entry.kind,
            DepReadKind::SourceFile | DepReadKind::IncludedFile | DepReadKind::AbsentFile
        ) && same_edited_path(
            &remap_from_logical(entry.key, build.root, build.options.build_dir()),
            edited,
            edited_canonical,
        )
    })
}

fn same_edited_path(path: &Path, edited: &Path, edited_canonical: Option<&Path>) -> bool {
    if normalize_lexical(path) == normalize_lexical(edited) {
        return true;
    }
    let Some(edited) = edited_canonical else {
        return false;
    };
    let Ok(path) = fs::canonicalize(path) else {
        return false;
    };
    path == edited
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    normalized.pop();
                } else if !matches!(
                    normalized.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    normalized.push(component.as_os_str());
                }
            }
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    normalized
}

fn saved_owner_invocations(
    build: &Build<'_>,
    owners: &[UnitId],
    test_plan: Option<&BuildPlan>,
    primary_id: UnitId,
    products: &mut Products,
) -> (Vec<ConsumerInvocation>, bool) {
    let mut invocations: Vec<ConsumerInvocation> = Vec::new();
    let mut suffixes: Vec<Option<Vec<String>>> = Vec::with_capacity(owners.len());
    let mut failed = false;
    for owner in owners {
        let unit = build.unit(*owner);
        let Ok(mut args) = arguments(build.root, unit) else {
            failed = true;
            suffixes.push(None);
            continue;
        };
        let start = args.len();
        let Ok(owner_products) = metadata(build, *owner, &mut args) else {
            failed = true;
            suffixes.push(None);
            continue;
        };
        products.extend(owner_products);
        let Ok(environment) = compiler_environment(build.root, unit, &build.config_env) else {
            failed = true;
            suffixes.push(None);
            continue;
        };
        suffixes.push(Some(args[start..].to_vec()));
        invocations.push((args, environment));
    }
    let Some(test_plan) = test_plan else {
        return (invocations, failed);
    };
    let primary = build.unit(primary_id);
    for owner_id in owner_candidates(test_plan, primary) {
        let Some(test_unit) = test_plan.units.iter().find(|unit| unit.unit_id == owner_id) else {
            failed = true;
            continue;
        };
        match test_owner_invocation(build, owners, &suffixes, test_unit) {
            Ok(invocation) => {
                if !invocations.contains(&invocation) {
                    invocations.push(invocation);
                }
            }
            Err(_) => failed = true,
        }
    }
    (invocations, failed)
}

fn corresponding_suffix<'a>(
    build: &Build<'_>,
    owners: &[UnitId],
    suffixes: &'a [Option<Vec<String>>],
    test_unit: &PlannedUnit,
) -> Option<&'a [String]> {
    for (index, owner) in owners.iter().enumerate() {
        let unit = build.unit(*owner);
        if same_owner_target(unit, test_unit) && same_externs(&unit.externs, &test_unit.externs) {
            return suffixes[index].as_deref();
        }
    }
    None
}

fn test_owner_invocation(
    build: &Build<'_>,
    owners: &[UnitId],
    suffixes: &[Option<Vec<String>>],
    test_unit: &PlannedUnit,
) -> Result<ConsumerInvocation> {
    let environment = compiler_environment(build.root, test_unit, &build.config_env)?;
    let mut args = arguments(build.root, test_unit)?;
    if !test_unit.externs.is_empty() {
        let suffix = corresponding_suffix(build, owners, suffixes, test_unit)
            .ok_or_else(|| invalid("test owner dependencies differ"))?;
        args.extend_from_slice(suffix);
    }
    Ok((args, environment))
}

fn changes_crate(arg: &str) -> bool {
    matches!(
        arg.split('=').next(),
        Some(
            "--target"
                | "--extern"
                | "--edition"
                | "--crate-name"
                | "--crate-type"
                | "--test"
                | "--remap-path-prefix"
        )
    ) || arg.starts_with("-Z")
}

fn shares_scope(plan: &BuildPlan, owner: &PlannedUnit, other: &PlannedUnit) -> bool {
    other.manifest_dir == owner.manifest_dir
        || plan.units.iter().any(|variant| {
            variant.crate_root == owner.crate_root && other.deps.contains(&variant.unit_id)
        })
}

fn binary_consumer(other: &PlannedUnit, owner: &PlannedUnit, library: Option<UnitId>) -> bool {
    owner.kind == TargetKind::Lib
        && other.manifest_dir == owner.manifest_dir
        && other.kind == TargetKind::Bin
        && !other.is_host
        && other.build_script_root.is_none()
        && !other.rustflags.iter().any(|arg| changes_crate(arg))
        && matches!(other.externs.as_slice(), [ext] if Some(ext.unit_id) == library && other.deps == [ext.unit_id])
}

fn owning_target<'a>(plan: &'a BuildPlan, root: &Path, path: &Path) -> Result<&'a PlannedUnit> {
    if plan.fallback_reason.is_some() {
        return Err(invalid("unsupported editor configuration"));
    }
    let mut best: Option<((bool, usize, bool), &PlannedUnit)> = None;
    let mut ambiguous = false;
    for unit in &plan.units {
        if !plan.roots.contains(&unit.unit_id) || unit.is_host {
            continue;
        }
        let source = root.join(&unit.crate_root);
        let Some(dir) = source.parent().filter(|dir| path.starts_with(dir)) else {
            continue;
        };
        let rank = (source == path, dir.components().count(), unit.is_test);
        if best.is_none_or(|(prior, _)| rank > prior) {
            best = Some((rank, unit));
            ambiguous = false;
        } else if best.is_some_and(|(prior, _)| rank == prior) {
            ambiguous = true;
        }
    }
    if ambiguous {
        return Err(invalid("ambiguous editor crate root"));
    }
    let (_, unit) = best.ok_or_else(|| invalid("no enabled editor target"))?;
    if unit.build_script_root.is_some() {
        return Err(invalid("editor cannot reproduce generated inputs"));
    }
    Ok(unit)
}

fn compiler_environment(
    root: &Path,
    unit: &PlannedUnit,
    config: &Environment,
) -> Result<Environment> {
    let name = unit.target_name.replace('-', "_");
    let mut environment = super::generator::package_environment(root, unit, &name)?;
    for (key, value) in config {
        if key.is_empty()
            || key.contains(['=', '\0'])
            || value.contains('\0')
            || matches!(
                key.as_str(),
                "PATH" | "HOME" | "SHELL" | "GLIBC_TUNABLES" | "GCONV_PATH" | "TMPDIR"
            )
            || ["LD_", "DYLD_", "RUST", "CRABINARY_", "MALLOC_", "CARGO_"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        {
            return Err(invalid("unsupported editor compiler environment"));
        }
        environment
            .entry(key.clone())
            .or_insert_with(|| value.clone());
    }
    Ok(environment)
}

fn arguments(root: &Path, unit: &PlannedUnit) -> Result<Vec<String>> {
    let source = root.join(&unit.crate_root);
    if !source.starts_with(root) || source.extension().is_none_or(|ext| ext != "rs") {
        return Err(invalid("invalid editor crate root"));
    }
    let mut args = vec![
        text(&source)?.to_owned(),
        format!("--crate-name={}", unit.target_name.replace('-', "_")),
        format!("--edition={}", unit.edition),
    ];
    match unit.mode {
        UnitMode::Harness => args.push("--test".into()),
        UnitMode::CustomHarness => args.push("--crate-type=bin".into()),
        UnitMode::Normal => {
            let [kind] = unit.crate_types.as_slice() else {
                return Err(invalid("ambiguous editor crate type"));
            };
            if !matches!(kind.as_str(), "lib" | "rlib" | "bin") {
                return Err(invalid("unsupported editor crate type"));
            }
            args.push(format!("--crate-type={kind}"));
        }
        UnitMode::DocTest => return Err(invalid("unsupported editor doctest")),
    }
    for cfg in &unit.cfg {
        if cfg != "test" || unit.mode != UnitMode::Harness {
            args.push(format!("--cfg={cfg}"));
        }
    }
    compiler_settings(unit, &mut args)?;
    Ok(args)
}

fn compiler_settings(unit: &PlannedUnit, args: &mut Vec<String>) -> Result<()> {
    let profile = &unit.profile;
    args.push(format!("-Cdebug-assertions={}", profile.debug_assertions));
    args.push(format!("-Coverflow-checks={}", profile.overflow_checks));
    if profile.opt_level != 0 || profile.opt_level_explicit {
        args.push(format!("-Copt-level={}", profile.opt_level_str()));
    }
    if profile.panic.is_abort() && !unit.is_test {
        args.push("-Cpanic=abort".into());
    }
    let mut flags = unit.rustflags.iter().map(String::as_str);
    while let Some(flag) = flags.next() {
        let missing = || invalid("missing editor compiler option");
        match flag {
            "--cfg" => {
                flags.next().ok_or_else(missing)?;
            }
            "-g" | "-v" | "--verbose" => {}
            _ if flag.starts_with("--cfg=") => {}
            "-C" | "--codegen" => codegen_setting(flags.next().ok_or_else(missing)?, args)?,
            "-O" => args.push("-Copt-level=2".into()),
            _ => {
                if let Some(option) = flag
                    .strip_prefix("-C")
                    .or_else(|| flag.strip_prefix("--codegen="))
                {
                    codegen_setting(option, args)?;
                } else {
                    args.push(diagnostic_setting(flag, &mut flags)?);
                }
            }
        }
    }
    Ok(())
}

fn codegen_setting(option: &str, args: &mut Vec<String>) -> Result<()> {
    let option = option.trim_start();
    match option {
        "debug-assertions" | "overflow-checks" => args.push(format!("-C{option}=yes")),
        _ => match option.split('=').next() {
            Some(
                "debug-assertions" | "overflow-checks" | "opt-level" | "opt_level" | "panic"
                | "target-feature" | "target-cpu" | "relocation-model" | "code-model",
            ) => args.push(format!("-C{option}")),
            Some(
                "debuginfo" | "codegen-units" | "link-arg" | "link-args" | "linker" | "lto"
                | "strip",
            ) => {}
            _ => return Err(invalid("unsupported editor codegen setting")),
        },
    }
    Ok(())
}

fn diagnostic_setting<'a>(
    flag: &'a str,
    flags: &mut impl Iterator<Item = &'a str>,
) -> Result<String> {
    let short = [
        ("-A", "--allow"),
        ("-W", "--warn"),
        ("-D", "--deny"),
        ("-F", "--forbid"),
    ];
    let (name, value) = if let Some((long, value)) = short
        .into_iter()
        .find_map(|(key, long)| flag.strip_prefix(key).map(|value| (long, value)))
    {
        (long, (!value.is_empty()).then_some(value))
    } else {
        flag.split_once('=')
            .map_or((flag, None), |(name, value)| (name, Some(value)))
    };
    if !matches!(
        name,
        "--allow"
            | "--warn"
            | "--deny"
            | "--forbid"
            | "--force-warn"
            | "--cap-lints"
            | "--check-cfg"
    ) {
        return Err(invalid("unsupported editor compiler setting"));
    }
    let value = value
        .or_else(|| flags.next())
        .filter(|s| !s.is_empty() && !s.starts_with(['-', '@']) && !s.contains('\0'))
        .ok_or_else(|| invalid("invalid editor diagnostic setting"))?;
    Ok(format!("{name}={value}"))
}

fn saved_products(
    build: &Build<'_>,
    id: UnitId,
    args: &mut Vec<String>,
    variants: &mut [Vec<String>],
    consumers: Vec<UnitId>,
) -> Result<(Products, Vec<ConsumerInvocation>)> {
    let mut invocations = Vec::with_capacity(consumers.len());
    let products = if let Some(&first) = consumers.first() {
        let mut dependencies = Vec::new();
        let products = metadata(build, first, &mut dependencies)?;
        for consumer in consumers {
            let mut invocation = arguments(build.root, build.unit(consumer))?;
            invocation.extend_from_slice(&dependencies);
            let env = compiler_environment(build.root, build.unit(consumer), &build.config_env)?;
            invocations.push((invocation, env));
        }
        products
    } else {
        let start = args.len();
        let products = metadata(build, id, args)?;
        for variant in variants {
            variant.extend_from_slice(&args[start..]);
        }
        products
    };
    Ok((products, invocations))
}

struct SavedBuildInputs<'a> {
    options: &'a Options<'a>,
    request: &'a CliRequest,
    target: PathBuf,
    plan: BuildPlan,
    cfg: String,
    config_env: Environment,
    adapter: PathBuf,
}

fn saved_build(inputs: SavedBuildInputs<'_>) -> Result<(File, Build<'_>)> {
    let options = inputs.options;
    let request = inputs.request;
    let lock = File::open(options.build_dir().join(".crabinary.lock")).map_err(io)?;
    lock.try_lock_shared()
        .map_err(|_| invalid("saved compiler inputs busy"))?;
    let store = GenerationStore::open(default_store_dir()?)?;
    let policy = AdmittedPolicy::new(
        &store,
        request,
        options.config_id(request, std::env::vars_os()),
    )?;
    let build = Build {
        root: &options.root,
        invocation_dir: request.workspace_root.clone(),
        target: inputs.target,
        plan: inputs.plan,
        store,
        jobs: options.jobs,
        permits: permit::PermitPool::host(options.jobs)?,
        cfg: inputs.cfg,
        config_env: inputs.config_env,
        adapter: inputs.adapter,
        request_id: 0,
        options,
        trust: request.trust.clone(),
        policy,
    };
    Ok((lock, build))
}

fn saved_inputs(
    request: &CliRequest,
    path: &Path,
    purpose: AnalysisPurpose,
) -> Result<(Vec<String>, EditorScope)> {
    let options = Options::parse(request)?;
    let adapter = inputs::binary(true)?;
    let (plan, target, cfg, config_env) = options.plan(request, &adapter)?;
    let (unit, targets) = selected(&plan, &options.root, path, purpose)?;
    let AdditionalTargets {
        mut variants,
        consumers,
        owners,
    } = targets;
    let mut withhold_actions = false;
    let mut args = arguments(&options.root, unit)?;
    let environment = compiler_environment(&options.root, unit, &config_env)?;
    let mut test_plan: Option<BuildPlan> = None;
    let mut package_contexts: Vec<SavedPackageContext> = Vec::new();
    if purpose == AnalysisPurpose::Actions {
        let (extra_plan, contexts, failed) =
            options.saved_action_variants(request, &adapter, unit, &args, &mut variants, path);
        test_plan = extra_plan;
        package_contexts = contexts;
        withhold_actions |= failed;
    }
    let pure_owners = owners_without_externs(&plan, &owners, test_plan.as_ref(), unit);
    let extern_owner_fallback = unit.externs.is_empty() && consumers.is_empty() && !pure_owners;
    if unit.externs.is_empty() && consumers.is_empty() && pure_owners {
        return Ok(saved_pure_scope(SavedPureScopeInputs {
            plan: &plan,
            owners: &owners,
            test_plan: test_plan.as_ref(),
            unit,
            root: &options.root,
            config_env: &config_env,
            package_contexts: &package_contexts,
            args,
            environment,
            variants,
            withhold_actions,
        }));
    }
    if !consumers.is_empty() && !request.trust.is_trusted() {
        return Err(invalid("consumer metadata requires a trusted workspace"));
    }
    let id = unit.unit_id;
    let (lock, build) = match saved_build(SavedBuildInputs {
        options: &options,
        request,
        target,
        plan,
        cfg,
        config_env,
        adapter,
    }) {
        Ok(pair) => pair,
        Err(_) if extern_owner_fallback => {
            return Ok((
                args,
                EditorScope {
                    environment,
                    variants,
                    withhold_actions: true,
                    ..EditorScope::default()
                },
            ));
        }
        Err(error) => return Err(error),
    };
    let (mut products, invocations) =
        saved_products(&build, id, &mut args, &mut variants, consumers)?;
    let (mut owner_invocations, owner_failed) = if purpose == AnalysisPurpose::Actions {
        saved_owner_invocations(&build, &owners, test_plan.as_ref(), id, &mut products)
    } else {
        (Vec::new(), false)
    };
    withhold_actions |= owner_failed;
    if purpose == AnalysisPurpose::Actions {
        let (package_converted, package_failed) =
            saved_package_owner_invocations(&build, &products, &package_contexts);
        append_invocations(&mut owner_invocations, package_converted);
        withhold_actions |=
            package_failed | dependency_lease_reads_edited(&build, &products, path, id);
    }
    Ok((
        args,
        EditorScope {
            environment,
            variants,
            consumers: invocations,
            owners: owner_invocations,
            withhold_actions,
            metadata: Some(SavedMetadata {
                _lock: lock,
                products,
                root: options.root.clone(),
                build_dir: options.build_dir().to_path_buf(),
            }),
        },
    ))
}

fn metadata(build: &Build<'_>, id: UnitId, args: &mut Vec<String>) -> Result<Products> {
    let target = build.unit(id);
    let mut needed = HashSet::new();
    let mut pending: Vec<_> = target.externs.iter().map(|ext| ext.unit_id).collect();
    while let Some(id) = pending.pop() {
        if needed.insert(id) {
            pending.extend(build.unit(id).externs.iter().map(|ext| ext.unit_id));
        }
    }
    let mut products = Products::new();
    for unit in &build.plan.units {
        if !needed.contains(&unit.unit_id) {
            continue;
        }
        if unit.kind != TargetKind::Lib || unit.is_host || unit.build_script_root.is_some() {
            return Err(invalid("unsupported editor dependency"));
        }
        let inv = build.invocation(unit, &products)?;
        let key = build.k1(&inv, &products)?;
        let lease = build
            .lookup_unit_lease(&inv, &products, key)?
            .ok_or_else(|| invalid("saved metadata missing or stale"))?;
        let dir = inv
            .primary
            .parent()
            .ok_or_else(|| invalid("missing metadata directory"))?;
        let primary = artifact(build, &lease, &inv.primary)?;
        if stored::digest(&inv.primary)? != primary.blob_digest {
            return Err(invalid("saved metadata changed"));
        }
        let interface = artifact(build, &lease, &dir.join("interface"))?;
        let bytes = lease
            .read_optional_artifact(interface)
            .into_stored()
            .ok_or_else(|| invalid("missing saved interface proof"))?;
        let mut product = Product::default();
        product.interface = SnapshotHash::from_bytes(
            bytes
                .try_into()
                .map_err(|_| invalid("invalid saved interface proof"))?,
        );
        args.push(format!("-Ldependency={}", text(dir)?));
        product.path = inv.primary;
        product.lease = Some(lease);
        products.insert(unit.unit_id, product);
    }
    for ext in &target.externs {
        let path = text(&products[&ext.unit_id].path)?;
        args.push(format!("--extern={}={path}", ext.name.replace('-', "_")));
    }
    Ok(products)
}

fn artifact<'a>(
    build: &Build<'_>,
    lease: &'a GenerationLease,
    path: &Path,
) -> Result<&'a crate::cache::StoredArtifactEntry> {
    let logical = remap_to_logical(path, build.root, build.options.build_dir());
    lease
        .manifest()
        .artifacts
        .iter()
        .find(|entry| entry.logical_path == logical && !entry.optional_omitted)
        .ok_or_else(|| invalid("incomplete saved metadata"))
}

#[cfg(test)]
mod tests {
    use super::AnalysisPurpose::{References, Rename, Target};
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    type Test = Result<(), Box<dyn std::error::Error>>;

    fn workspace() -> std::io::Result<impl std::ops::Deref<Target = PathBuf>> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "crabinary-editor-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir(&dir)?;
        Ok(std::mem::DropGuard::new(dir, |dir| {
            let _ = fs::remove_dir_all(dir);
        }))
    }

    #[test]
    fn complete_queries_refuse_library_uses_in_binary_and_integration_targets() -> Test {
        for caller in ["src/main.rs", "tests/use_probe.rs"] {
            let root = workspace()?;
            fs::create_dir(root.join("src"))?;
            fs::create_dir(root.join("tests"))?;
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n",
            )?;
            let source = root.join("src/lib.rs");
            fs::write(&source, "pub fn old() {}")?;
            let trust = WorkspaceTrust::Untrusted;
            drop(editor_inputs(&root, &source, &trust, Rename)?);
            fs::write(root.join(caller), "fn main() { probe::old(); }")?;
            let (args, _lease) = editor_inputs(&root, &source, &trust, Target)?;
            assert!(args.iter().any(|arg| Path::new(arg) == source));
            assert!(
                editor_inputs(&root, &source, &trust, Rename).is_err(),
                "{caller}"
            );
            assert!(editor_inputs(&root, &source, &trust, References).is_err());
        }
        Ok(())
    }

    #[test]
    fn complete_queries_include_dependents_outside_default_members() -> Test {
        let root = workspace()?;
        fs::create_dir(root.join("src"))?;
        fs::create_dir_all(root.join("app/src"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\nedition='2021'\n\
             [workspace]\nmembers=['app']\ndefault-members=['.']\n",
        )?;
        let source = root.join("src/lib.rs");
        fs::write(&source, "pub fn old() {}")?;
        let app = "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n";
        fs::write(root.join("app/Cargo.toml"), app)?;
        fs::write(root.join("app/src/main.rs"), "fn main() {}")?;
        let trust = WorkspaceTrust::Untrusted;
        drop(editor_inputs(&root, &source, &trust, Rename)?);
        fs::write(
            root.join("app/Cargo.toml"),
            format!("{app}[dependencies]\nprobe={{path='..'}}\n"),
        )?;
        fs::write(root.join("app/src/main.rs"), "fn main() { probe::old(); }")?;
        drop(editor_inputs(&root, &source, &trust, Target)?);
        assert!(editor_inputs(&root, &source, &trust, Rename).is_err());
        assert!(editor_inputs(&root, &source, &trust, References).is_err());
        Ok(())
    }

    #[test]
    fn complete_queries_include_unit_tests_but_refuse_conflicting_panic_modes() -> Test {
        let root = workspace()?;
        fs::create_dir(root.join("src"))?;
        let manifest = "[package]\nname='probe'\nversion='0.1.0'\n";
        let source = root.join("src/lib.rs");
        fs::write(
            &source,
            "pub fn old() {}\n#[cfg(test)] fn caller() { old(); }",
        )?;
        let env = EnvVars::from_vars(std::iter::empty())?;
        for (settings, harness) in [("", true), ("[lib]\ntest=false\nbench=false\n", false)] {
            fs::write(root.join("Cargo.toml"), format!("{manifest}{settings}"))?;
            let plan = local_plan(&root, &root, &env, Rename)?.ok_or("expected local plan")?;
            let args = arguments(&root, selected(&plan, &root, &source, Rename)?.0)?;
            assert_eq!(args.iter().any(|arg| arg == "--test"), harness);
        }
        fs::write(
            root.join("Cargo.toml"),
            format!("{manifest}[profile.dev]\npanic='abort'\n"),
        )?;
        let plan = local_plan(&root, &root, &env, Rename)?.ok_or("expected local plan")?;
        assert!(selected(&plan, &root, &source, Target)?.0.is_test);
        assert!(matches!(
            selected(&plan, &root, &source, Rename),
            Err(crate::error::CrabinaryError::InvalidInput { .. })
        ));
        Ok(())
    }

    #[test]
    fn editor_compiles_callers_selected_by_profile_and_rustflag_overrides() -> Test {
        let root = workspace()?;
        fs::create_dir(root.join("src"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\n[profile.dev]\ndebug-assertions=false\n",
        )?;
        let source = root.join("src/lib.rs");
        fs::write(
            root.join("src/child.rs"),
            "pub fn caller() { super::old(); }",
        )?;
        for (flags, gate) in [
            ("", "not(debug_assertions)"),
            ("-C debug-assertions=yes", "debug_assertions"),
            ("-Cdebug-assertions", "debug_assertions"),
        ] {
            fs::write(
                &source,
                format!("pub fn old() {{}}\n#[cfg({gate})] mod child;\npub use child::caller;"),
            )?;
            let env = EnvVars::from_vars(std::iter::once(("RUSTFLAGS".into(), flags.into())))?;
            let plan = local_plan(&root, &root, &env, Rename)?.ok_or("expected local plan")?;
            let args = arguments(&root, selected(&plan, &root, &source, Rename)?.0)?;
            let output = std::process::Command::new("rustc")
                .args(args)
                .args(["--emit=metadata", "--out-dir"])
                .arg(&*root)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(())
    }

    #[test]
    fn child_uses_the_members_crate_root_edition_and_default_feature_closure() -> Test {
        let root = workspace()?;
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=['member']\n[workspace.package]\nedition='2021'\n",
        )?;
        fs::create_dir_all(root.join("member/code"))?;
        fs::write(
            root.join("member/Cargo.toml"),
            "[package]\nname='example-app'\nversion='0.1.0'\nedition.workspace=true\n\
             [lib]\npath='code/root.rs'\n[features]\ndefault=['outer']\nouter=['gate']\ngate=[]\noff=[]\n[dependencies]\n",
        )?;
        let source = root.join("member/code/root.rs");
        let child = root.join("member/code/child.rs");
        fs::write(
            &source,
            "pub fn target() {}\n#[cfg(feature=\"gate\")] mod child;",
        )?;
        fs::write(&child, "fn caller() { super::target(); }")?;
        let (args, _leases) = editor_inputs(&root, &child, &WorkspaceTrust::Untrusted, Target)?;
        assert!(args.iter().any(|arg| Path::new(arg) == source));
        for expected in [
            "--edition=2021",
            "--crate-name=example_app",
            "--cfg=feature=\"gate\"",
        ] {
            assert!(args.iter().any(|arg| arg == expected), "{args:?}");
        }
        assert!(!args.iter().any(|arg| arg == "--cfg=feature=\"off\""));
        Ok(())
    }

    #[test]
    fn harness_and_custom_test_targets_enable_test_cfg_without_replacing_custom_main() -> Test {
        let root = workspace()?;
        fs::create_dir(root.join("tests"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\n[[test]]\nname='ordinary'\n[[test]]\nname='custom'\nharness=false\n",
        )?;
        let standard = root.join("tests/ordinary.rs");
        let custom = root.join("tests/custom.rs");
        fs::write(&standard, "#[test] fn check() {}")?;
        fs::write(&custom, "#[cfg(test)] fn main() {}")?;
        let (args, _leases) = editor_inputs(&root, &standard, &WorkspaceTrust::Untrusted, Target)?;
        assert!(args.iter().any(|arg| arg == "--test"));
        let (args, _leases) = editor_inputs(&root, &custom, &WorkspaceTrust::Untrusted, Target)?;
        assert!(!args.iter().any(|arg| arg == "--test"));
        assert!(args.iter().any(|arg| arg == "--cfg=test"));
        assert!(args.iter().any(|arg| arg == "--crate-type=bin"));
        Ok(())
    }

    #[test]
    fn missing_generated_cfg_or_metadata_never_becomes_a_standalone_edit() -> Test {
        let root = workspace()?;
        fs::create_dir(root.join("src"))?;
        let source = root.join("src/lib.rs");
        fs::write(&source, "pub fn target() {}")?;
        let manifest = "[package]\nname='probe'\nversion='0.1.0'\n";
        fs::write(root.join("Cargo.toml"), manifest)?;
        fs::write(
            root.join("build.rs"),
            "fn main() { std::fs::write(\"ran\", b\"\").unwrap(); }",
        )?;
        assert!(editor_inputs(&root, &source, &WorkspaceTrust::Untrusted, Target).is_err());
        assert!(!root.join("ran").exists());
        fs::remove_file(root.join("build.rs"))?;
        fs::write(
            root.join("Cargo.toml"),
            format!("{manifest}[dependencies]\nmissing={{path='absent'}}\n"),
        )?;
        assert!(editor_inputs(&root, &source, &WorkspaceTrust::Untrusted, Target).is_err());
        Ok(())
    }

    #[test]
    fn configured_cfg_selects_modules_without_invoking_a_workspace_tool() -> Test {
        let root = workspace()?;
        fs::create_dir(root.join("src"))?;
        fs::create_dir(root.join(".cargo"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\n",
        )?;
        fs::write(
            root.join(".cargo/config.toml"),
            "[build]\nrustflags=['--cfg', 'extra_module']\n",
        )?;
        let source = root.join("src/lib.rs");
        fs::write(&source, "#[cfg(extra_module)] mod extra;")?;
        fs::write(root.join("src/extra.rs"), "pub fn target() {}")?;
        let env = EnvVars::from_vars(std::iter::empty())?;
        let plan = local_plan(&root, &root, &env, Target)?.ok_or("unexpected external lookup")?;
        let args = arguments(&root, selected(&plan, &root, &source, Target)?.0)?;
        assert!(args.iter().any(|arg| arg == "--cfg=extra_module"));
        Ok(())
    }

    #[test]
    fn actions_carry_per_owner_environments_and_test_profile_variants() -> Test {
        let root = workspace()?;
        fs::create_dir_all(root.join("src/bin"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[profile.test]\ndebug-assertions=false\n",
        )?;
        let source = root.join("src/lib.rs");
        fs::write(&source, "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n")?;
        fs::write(
            root.join("src/bin/appbin.rs"),
            "#[path = \"../lib.rs\"]\nmod api;\nfn main() { api::f(); }\n",
        )?;
        let trust = WorkspaceTrust::Trusted(crate::adapter::TrustGrant::full(root.clone()));
        let (_args, scope) = editor_inputs(&root, &source, &trust, AnalysisPurpose::Actions)?;
        assert_eq!(
            scope
                .environment
                .get("CARGO_CRATE_NAME")
                .map(String::as_str),
            Some("probe")
        );
        assert!(!scope.environment.contains_key("CARGO_BIN_NAME"));
        assert!(
            scope
                .variants
                .iter()
                .any(|variant| variant.iter().any(|arg| arg == "-Cdebug-assertions=false")),
            "missing test-profile variant"
        );
        assert!(
            scope.owners.iter().any(|(args, environment)| {
                args.iter().any(|arg| arg == "--crate-name=appbin")
                    && environment.get("CARGO_BIN_NAME").map(String::as_str) == Some("appbin")
                    && environment.get("CARGO_CRATE_NAME").map(String::as_str) == Some("appbin")
            }),
            "missing bin owner environment"
        );
        Ok(())
    }

    #[test]
    fn standalone_library_keeps_its_root_for_sibling_queries() -> Test {
        let root = workspace()?;
        let source = root.join("lib.rs");
        fs::write(&source, "mod child;")?;
        let child = root.join("child.rs");
        fs::write(&child, "pub fn f() {}")?;
        let (args, _leases) = editor_inputs(&root, &child, &WorkspaceTrust::Untrusted, Target)?;
        assert!(args.iter().any(|arg| Path::new(arg) == source));
        assert!(args.iter().any(|arg| arg == "--crate-type=lib"));
        Ok(())
    }
}
