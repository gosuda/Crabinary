use std::collections::{HashMap, HashSet};

use super::features::{self, Activation, Domain};
use super::flags::FlagAudit;
use super::packages::{DepKind, Package, Packages};
use super::profiles::Profiles;
use super::targets::Target;
use super::{
    BuildScriptEnv, CodegenPath, ConfigId, CrabinaryError, DevPolicyVersion, PanicStrategy,
    PlanCommand, PlannedExtern, PlannedUnit, ProfileSettings, SnapshotHash, TargetKind,
    TargetSelection, UnitId, UnitMode, WorkspacePlanInput, hash_str,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    domain: Domain,
    target: usize,
    mode: UnitMode,
    test_dependency: bool,
}

impl Key {
    fn normal(domain: Domain, target: usize) -> Self {
        Self {
            domain,
            target,
            mode: UnitMode::Normal,
            test_dependency: false,
        }
    }

    fn requires_unwind(self) -> bool {
        self.mode != UnitMode::Normal || self.test_dependency
    }
}

struct Edge {
    key: Key,
    name: Option<String>,
}

#[derive(Default)]
struct Producers {
    units: Vec<PlannedUnit>,
    by_id: HashMap<UnitId, usize>,
    outputs: HashSet<String>,
}

impl Producers {
    fn intern(&mut self, unit: PlannedUnit) -> Result<usize, CrabinaryError> {
        if let Some(&index) = self.by_id.get(&unit.unit_id) {
            if self.units[index] != unit {
                return Err(invalid(format!(
                    "conflicting producers for {:?}",
                    unit.unit_id
                )));
            }
            return Ok(index);
        }
        if unit.kind == TargetKind::BuildScript && !self.outputs.insert(unit.out_dir_rel.clone()) {
            return Err(invalid(format!(
                "conflicting generators for {}",
                unit.out_dir_rel
            )));
        }
        let index = self.units.len();
        self.by_id.insert(unit.unit_id, index);
        self.units.push(unit);
        Ok(index)
    }
}

struct Graph<'a> {
    input: &'a WorkspacePlanInput<'a>,
    packages: &'a Packages<'a>,
    profiles: &'a Profiles<'a>,
    flags: &'a FlagAudit,
    policy: DevPolicyVersion,
    active: HashMap<Domain, Activation>,
}

fn invalid(detail: String) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "Cargo target graph",
        detail,
    }
}

pub(super) fn resolve(
    input: &WorkspacePlanInput<'_>,
    packages: &Packages<'_>,
    profiles: &Profiles<'_>,
    flags: &FlagAudit,
    policy: DevPolicyVersion,
) -> Result<(Vec<PlannedUnit>, Vec<UnitId>), CrabinaryError> {
    let graph = Graph {
        input,
        packages,
        profiles,
        flags,
        policy,
        active: features::resolve(input, packages)?,
    };
    graph.schedule(&graph.roots()?)
}

impl Graph<'_> {
    fn roots(&self) -> Result<Vec<Key>, CrabinaryError> {
        let input = self.input;
        let mut roots = Vec::new();
        if input.options.targets.is_empty() {
            for &id in &self.packages.selected {
                self.defaults(id, &mut roots);
            }
        } else {
            for &selector in input.options.targets {
                let mut matched = false;
                for &id in &self.packages.selected {
                    matched |= self.select(id, selector, &mut roots)?;
                }
                if !matched
                    && !matches!(
                        selector,
                        TargetSelection::Bench(None)
                            | TargetSelection::Test(None)
                            | TargetSelection::All
                    )
                {
                    return Err(invalid(format!("no selected target matches {selector:?}")));
                }
            }
        }
        let mut unique = HashSet::new();
        roots.retain(|key| unique.insert(*key));
        if input.command == PlanCommand::Run
            && (roots.len() != 1
                || !matches!(
                    self.target(roots[0]).kind,
                    TargetKind::Bin | TargetKind::Example
                ))
        {
            return Err(invalid(
                "run requires one runnable binary or example".to_owned(),
            ));
        }
        if roots.is_empty()
            && input.options.targets.is_empty()
            && input.command != PlanCommand::Test
        {
            return Err(invalid("no enabled targets".to_owned()));
        }
        Ok(roots)
    }

    fn enabled(&self, domain: Domain, target: &Target) -> bool {
        target.requires.iter().all(|requirement| {
            let active = &self.active[&domain];
            let Some((alias, feature)) = requirement.split_once('/') else {
                return active.features.contains(requirement);
            };
            active.edges.iter().any(|&(index, child)| {
                let dep = &self.packages.entries[domain.package].deps[index];
                dep.kind != DepKind::Build
                    && dep.alias == alias
                    && self.active[&child].features.contains(feature)
            })
        })
    }

    fn defaults(&self, package: usize, roots: &mut Vec<Key>) {
        let pkg = &self.packages.entries[package];
        for (idx, target) in pkg.targets.iter().enumerate() {
            let domain = Domain::root(package, target.kind);
            if !self.enabled(domain, target) {
                continue;
            }
            let normal = Key::normal(domain, idx);
            match self.input.command {
                PlanCommand::Build | PlanCommand::Check
                    if target.kind.is_lib() || target.kind == TargetKind::Bin =>
                {
                    roots.push(normal);
                }
                PlanCommand::Run
                    if target.kind == TargetKind::Bin
                        && pkg
                            .default_run
                            .as_ref()
                            .is_none_or(|name| name == &target.name) =>
                {
                    roots.push(normal);
                }
                PlanCommand::Test => {
                    if target.test {
                        roots.push(Key {
                            mode: target.test_mode,
                            ..normal
                        });
                    } else if target.kind == TargetKind::Example {
                        roots.push(normal);
                    }
                    if target.doctest && !self.input.options.no_run {
                        roots.push(Key {
                            mode: UnitMode::DocTest,
                            ..normal
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn select(
        &self,
        package: usize,
        selector: TargetSelection<'_>,
        roots: &mut Vec<Key>,
    ) -> Result<bool, CrabinaryError> {
        let pkg = &self.packages.entries[package];
        let mut matched = false;
        for (idx, target) in pkg.targets.iter().enumerate() {
            if !selects(selector, target) {
                continue;
            }
            let domain = Domain::root(package, target.kind);
            if !self.enabled(domain, target) {
                if matches!(
                    selector,
                    TargetSelection::Bin(Some(_))
                        | TargetSelection::Test(Some(_))
                        | TargetSelection::Example(Some(_))
                        | TargetSelection::Bench(Some(_))
                ) {
                    return Err(invalid(format!(
                        "{} requires features {:?}",
                        target.name, target.requires
                    )));
                }
                continue;
            }
            matched = true;
            let normal = Key::normal(domain, idx);
            if selector == TargetSelection::Doc {
                if self.input.command != PlanCommand::Test || self.input.options.no_run {
                    return Err(invalid(
                        "--doc requires a test execution request".to_owned(),
                    ));
                }
                roots.push(Key {
                    mode: UnitMode::DocTest,
                    ..normal
                });
                continue;
            }
            let harness = Key {
                mode: target.test_mode,
                ..normal
            };
            let testing = self.input.command == PlanCommand::Test;
            if selector == TargetSelection::All {
                let regular =
                    !matches!(target.kind, TargetKind::IntegrationTest | TargetKind::Bench);
                if regular && !testing {
                    roots.push(normal);
                }
                if target.test || target.bench || (regular && testing) {
                    roots.push(harness);
                }
            } else if testing
                || matches!(
                    selector,
                    TargetSelection::Test(_) | TargetSelection::Bench(_)
                )
            {
                roots.push(harness);
            } else {
                roots.push(normal);
            }
        }
        Ok(matched)
    }

    fn target(&self, key: Key) -> &Target {
        &self.packages.entries[key.domain.package].targets[key.target]
    }

    fn schedule(&self, roots: &[Key]) -> Result<(Vec<PlannedUnit>, Vec<UnitId>), CrabinaryError> {
        let mut producers = Producers::default();
        let mut built = HashMap::new();
        let mut visiting = HashSet::new();
        let mut stack: Vec<(Key, Option<Vec<Edge>>)> = Vec::new();
        for &root in roots {
            stack.push((root, None));
            while let Some((key, ready)) = stack.pop() {
                if built.contains_key(&key) {
                    continue;
                }
                if let Some(edges) = ready {
                    let unit = self.compile(key, edges, &built, &producers.units)?;
                    visiting.remove(&key);
                    built.insert(key, producers.intern(unit)?);
                    continue;
                }
                if !visiting.insert(key) {
                    return Err(invalid(format!(
                        "cyclic dependency through {}",
                        self.target(key).path.display()
                    )));
                }
                let edges = self.edges(key)?;
                let start = stack.len();
                stack.extend(edges.iter().rev().map(|edge| (edge.key, None)));
                stack.insert(start, (key, Some(edges)));
            }
        }
        let units = producers.units;
        let ids = roots.iter().map(|key| units[built[key]].unit_id).collect();
        Ok((units, ids))
    }

    fn edges(&self, key: Key) -> Result<Vec<Edge>, CrabinaryError> {
        let pkg = &self.packages.entries[key.domain.package];
        let target = self.target(key);
        if !self.packages.files.contains(&target.path) {
            return Err(invalid(format!(
                "missing source file {}",
                target.path.display()
            )));
        }
        let mut edges = Vec::new();
        let test_dependency =
            key.requires_unwind() && self.profiles.panic.is_abort() && self.flags.panic.is_none();
        let dependency = |domain: Domain, target| Key {
            test_dependency: test_dependency && !domain.host,
            ..Key::normal(domain, target)
        };
        let script = target.kind == TargetKind::BuildScript;
        let dev = key.mode != UnitMode::Normal
            || matches!(target.kind, TargetKind::Example | TargetKind::Bench);
        if !script {
            if let Some(idx) = pkg.script() {
                edges.push(Edge {
                    key: Key::normal(key.domain, idx),
                    name: None,
                });
            }
            if (!target.kind.is_lib() || key.mode == UnitMode::DocTest)
                && let Some(idx) = pkg.lib()
            {
                edges.push(Edge {
                    key: dependency(Domain::root(key.domain.package, pkg.targets[idx].kind), idx),
                    name: Some(pkg.targets[idx].name.clone()),
                });
            }
            if matches!(target.kind, TargetKind::IntegrationTest | TargetKind::Bench) {
                for (idx, _) in
                    pkg.targets.iter().enumerate().filter(|(_, bin)| {
                        bin.kind == TargetKind::Bin && self.enabled(key.domain, bin)
                    })
                {
                    edges.push(Edge {
                        key: dependency(key.domain, idx),
                        name: None,
                    });
                }
            }
        }
        for &(idx, child) in &self.active[&key.domain].edges {
            let dep = &pkg.deps[idx];
            let producer = &self.packages.entries[child.package];
            if script
                && dep.kind == DepKind::Normal
                && producer.links.is_some()
                && let Some(idx) = producer.script()
            {
                edges.push(Edge {
                    key: Key::normal(child, idx),
                    name: None,
                });
            }
            if script != (dep.kind == DepKind::Build) || (dep.kind == DepKind::Dev && !dev) {
                continue;
            }
            let lib = producer
                .lib()
                .ok_or_else(|| invalid(format!("missing library {}", producer.name)))?;
            let name = if dep.alias == dep.package {
                producer.targets[lib].name.clone()
            } else {
                dep.alias.replace('-', "_")
            };
            let child_key = dependency(child, lib);
            if let Some(edge) = edges
                .iter()
                .find(|edge| edge.name.as_deref() == Some(&name))
            {
                if edge.key != child_key {
                    return Err(invalid(format!("conflicting extern name {name}")));
                }
            } else {
                edges.push(Edge {
                    key: child_key,
                    name: Some(name),
                });
            }
        }
        Ok(edges)
    }

    fn compiler_flags(&self, mode: UnitMode, host: bool) -> &[String] {
        if mode == UnitMode::DocTest {
            &[]
        } else {
            self.flags.for_host(self.input, host)
        }
    }

    fn compile(
        &self,
        key: Key,
        edges: Vec<Edge>,
        built: &HashMap<Key, usize>,
        units: &[PlannedUnit],
    ) -> Result<PlannedUnit, CrabinaryError> {
        let pkg = &self.packages.entries[key.domain.package];
        let target = self.target(key);
        let script = target.kind == TargetKind::BuildScript;
        let host = key.domain.host || script;
        let rustflags = self.compiler_flags(key.mode, host);
        let mut profile = self.profiles.for_package(pkg, host)?;
        if key.requires_unwind() {
            profile.panic = PanicStrategy::Unwind;
        }
        if !rustflags.is_empty()
            && let Some(panic) = self.flags.panic
        {
            profile.panic = panic;
        }
        let codegen_path = self.flags.codegen(
            self.input,
            self.policy,
            target,
            &profile,
            host,
            self.profiles.release,
        );
        let features: Vec<_> = self.active[&key.domain].features.iter().cloned().collect();
        let mut cfg: Vec<_> = features.iter().map(|f| format!("feature={f:?}")).collect();
        if key.mode != UnitMode::Normal {
            cfg.push("test".to_owned());
        }
        if !rustflags.is_empty() {
            cfg.extend_from_slice(&self.flags.cfg);
        }
        let mut unit = PlannedUnit {
            unit_id: UnitId(SnapshotHash::ZERO),
            config_id: ConfigId(SnapshotHash::ZERO),
            package_name: pkg.name.clone(),
            package_version: pkg.version.clone(),
            source: pkg.source.clone(),
            manifest_dir: pkg.dir.clone(),
            links: pkg.links.clone(),
            kind: target.kind,
            mode: key.mode,
            triple: self.triple(host).to_owned(),
            target_name: target.name.clone(),
            crate_root: target.path.clone(),
            deps: Vec::with_capacity(edges.len()),
            externs: Vec::new(),
            script_env: script
                .then(|| self.script_env(pkg, key.domain))
                .transpose()?,
            codegen_path,
            is_host: host,
            is_test: key.mode != UnitMode::Normal,
            edition: target.edition.as_ref().unwrap_or(&pkg.edition).clone(),
            crate_types: target.crate_types.clone(),
            features,
            cfg,
            profile,
            rustflags: pkg
                .lints
                .as_deref()
                .unwrap_or_default()
                .iter()
                .chain(&pkg.check_cfg)
                .chain(rustflags)
                .cloned()
                .collect(),
            build_script_root: pkg.script().map(|idx| pkg.targets[idx].path.clone()),
            out_dir_rel: String::new(),
            dev_policy: self.policy,
        };
        for edge in edges {
            let idx = built
                .get(&edge.key)
                .ok_or_else(|| invalid(format!("unscheduled dependency of {}", target.name)))?;
            let producer = &units[*idx];
            if !unit.deps.contains(&producer.unit_id) {
                unit.deps.push(producer.unit_id);
            }
            if let Some(name) = edge.name {
                unit.externs.push(PlannedExtern {
                    name,
                    unit_id: producer.unit_id,
                    crate_root: producer.crate_root.clone(),
                });
            }
            if producer.kind == TargetKind::BuildScript && edge.key.domain == key.domain {
                unit.out_dir_rel.clone_from(&producer.out_dir_rel);
            }
        }
        unit.config_id = self.config_id(&unit);
        let mut identity = self.identity(&unit, pkg);
        if script {
            let digest = identity.finalize().to_hex();
            unit.out_dir_rel = self.script_out_dir(&unit, key.domain, &digest[..16])?;
        }
        hash_str(&mut identity, &unit.out_dir_rel);
        unit.unit_id = UnitId(SnapshotHash::from_bytes(*identity.finalize().as_bytes()));
        Ok(unit)
    }

    fn triple(&self, host: bool) -> &str {
        if host {
            self.input.host_triple
        } else {
            self.input.target_triple
        }
    }

    fn script_out_dir(
        &self,
        unit: &PlannedUnit,
        domain: Domain,
        id: &str,
    ) -> Result<String, CrabinaryError> {
        let dir = match unit.profile.profile_name.as_str() {
            "dev" | "test" => "debug",
            "bench" => "release",
            name => name,
        };
        let (target, slash) = if !domain.host && self.input.separate_target() {
            let target = self.input.target_triple;
            if !target.split('.').all(super::valid_artifact_name) {
                return Err(invalid(format!("invalid target triple {target:?}")));
            }
            (target, "/")
        } else {
            ("", "")
        };
        Ok(format!(
            "{target}{slash}{dir}/build/{}/{id}/out",
            unit.package_name
        ))
    }

    fn script_env(&self, pkg: &Package, domain: Domain) -> Result<BuildScriptEnv, CrabinaryError> {
        let profile = self.profiles.for_package(pkg, domain.host)?;
        Ok(BuildScriptEnv {
            opt_level: profile.opt_level_str(),
            debug: profile.debug != 0,
            profile: if self.profiles.release {
                "release"
            } else {
                "debug"
            },
            target: self.triple(domain.host).to_owned(),
            rustflags: if domain.host && self.input.separate_target() {
                Vec::new()
            } else {
                self.flags.rustflags[self.flags.user_flags_start..].to_vec()
            },
        })
    }

    fn config_id(&self, unit: &PlannedUnit) -> ConfigId {
        let mut h = blake3::Hasher::new();
        h.update(b"crabinary.config.v2");
        h.update(self.input.toolchain.as_bytes());
        h.update(&[
            self.packages.resolver,
            u8::from(unit.is_host),
            unit.mode as u8,
        ]);
        hash_str(&mut h, &unit.triple);
        hash_str(&mut h, self.input.host_triple);
        hash_profile(&mut h, &unit.profile);
        hash_list(&mut h, &unit.rustflags);
        hash_list(&mut h, &unit.cfg);
        h.update(&self.policy.0.to_le_bytes());
        match unit.codegen_path {
            CodegenPath::Reference(reason) => h.update(&[0, reason.as_tag()]),
            CodegenPath::DevPolicy { passes, .. } => h.update(&[1, passes.bits()]),
        };
        if let Some(env) = &unit.script_env {
            hash_str(&mut h, env.profile);
            hash_str(&mut h, env.opt_level);
            h.update(&[u8::from(env.debug)]);
            hash_str(&mut h, &env.target);
            hash_list(&mut h, &env.rustflags);
            match &self.flags.linker {
                Some(linker) => {
                    h.update(&[1]);
                    hash_str(&mut h, linker);
                }
                None => {
                    h.update(&[0]);
                }
            }
        }
        ConfigId(SnapshotHash::from_bytes(*h.finalize().as_bytes()))
    }

    fn identity(&self, unit: &PlannedUnit, pkg: &Package) -> blake3::Hasher {
        let mut h = blake3::Hasher::new();
        h.update(b"crabinary.unit.v2");
        h.update(unit.config_id.0.as_bytes());
        for text in [&pkg.name, &pkg.version, &unit.edition, &unit.target_name] {
            hash_str(&mut h, text);
        }
        hash_str(&mut h, pkg.source.as_deref().unwrap_or(""));
        hash_str(&mut h, pkg.links.as_deref().unwrap_or(""));
        hash_str(&mut h, &unit.crate_root.to_string_lossy());
        hash_str(&mut h, &pkg.dir.to_string_lossy());
        if let Some(idx) = pkg.lock_index {
            hash_str(
                &mut h,
                self.packages.lock.packages[idx]
                    .checksum
                    .as_deref()
                    .unwrap_or(""),
            );
        }
        h.update(&[unit.kind as u8]);
        hash_list(&mut h, &unit.crate_types);
        hash_list(&mut h, &unit.features);
        h.update(&(unit.deps.len() as u64).to_le_bytes());
        for dep in &unit.deps {
            h.update(dep.0.as_bytes());
        }
        h.update(&(unit.externs.len() as u64).to_le_bytes());
        for ext in &unit.externs {
            hash_str(&mut h, &ext.name);
            h.update(ext.unit_id.0.as_bytes());
        }
        h
    }
}

fn hash_list(h: &mut blake3::Hasher, values: &[String]) {
    h.update(&(values.len() as u64).to_le_bytes());
    for value in values {
        hash_str(h, value);
    }
}

fn hash_profile(h: &mut blake3::Hasher, profile: &ProfileSettings) {
    h.update(&[
        profile.opt_level,
        profile.debug,
        u8::from(profile.debug_assertions),
        u8::from(profile.overflow_checks),
        profile.lto.tag(),
        u8::from(profile.panic.is_abort()),
        profile.incremental.map_or(2, u8::from),
    ]);
    h.update(&(profile.codegen.len() as u64).to_le_bytes());
    for (key, value) in &profile.codegen {
        hash_str(h, key);
        hash_str(h, value);
    }
}

fn selects(selector: TargetSelection<'_>, target: &Target) -> bool {
    let kind = target.kind;
    match selector {
        TargetSelection::Lib => kind.is_lib(),
        TargetSelection::Doc => target.doctest,
        TargetSelection::Bin(name) => {
            kind == TargetKind::Bin && name.is_none_or(|name| name == target.name)
        }
        TargetSelection::Test(Some(name)) => {
            kind == TargetKind::IntegrationTest && name == target.name
        }
        TargetSelection::Test(None) => target.test,
        TargetSelection::Example(name) => {
            kind == TargetKind::Example && name.is_none_or(|name| name == target.name)
        }
        TargetSelection::Bench(Some(name)) => kind == TargetKind::Bench && name == target.name,
        TargetSelection::Bench(None) => target.bench,
        TargetSelection::All => kind != TargetKind::BuildScript,
    }
}
