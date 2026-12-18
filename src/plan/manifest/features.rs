use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::packages::{DepKind, Dependency, Package, Packages};
use super::targets::matches_platform;
use super::{CrabinaryError, PlanCommand, TargetKind, TargetSelection, WorkspacePlanInput};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Domain {
    pub package: usize,
    pub host: bool,
}

impl Domain {
    pub fn root(package: usize, kind: TargetKind) -> Self {
        Self {
            package,
            host: kind == TargetKind::ProcMacro,
        }
    }
}

#[derive(Default)]
pub(super) struct Activation {
    pub features: BTreeSet<String>,
    pub edges: Vec<(usize, Domain)>,
    requested: BTreeSet<String>,
}

#[derive(Default)]
struct Expansion<'a> {
    features: BTreeSet<&'a str>,
    optional: HashSet<&'a str>,
    forwarded: HashMap<&'a str, Vec<&'a str>>,
}

fn invalid(message: String) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "features",
        detail: message,
    }
}

impl<'a> Expansion<'a> {
    fn expand(pkg: &'a Package, requested: &'a BTreeSet<String>) -> Result<Self, CrabinaryError> {
        let mut out = Self::default();
        let mut queue: Vec<_> = requested.iter().map(String::as_str).collect();
        while let Some(item) = queue.pop() {
            if let Some(alias) = item.strip_prefix("dep:") {
                if !pkg
                    .deps
                    .iter()
                    .any(|dep| dep.alias == alias && dep.optional)
                {
                    return Err(invalid(format!("{item} is not optional in {}", pkg.name)));
                }
                out.optional.insert(alias);
            } else if let Some((key, feature)) = item.split_once('/') {
                out.forward(pkg, key, feature, &mut queue)?;
            } else if out.features.insert(item) {
                let enabled = pkg
                    .features
                    .get(item)
                    .ok_or_else(|| invalid(format!("unknown feature {item} of {}", pkg.name)))?;
                queue.extend(enabled.iter().map(String::as_str));
            }
        }
        Ok(out)
    }

    fn forward(
        &mut self,
        pkg: &'a Package,
        key: &'a str,
        feature: &'a str,
        queue: &mut Vec<&'a str>,
    ) -> Result<(), CrabinaryError> {
        let weak = key.strip_suffix('?');
        let alias = weak.unwrap_or(key);
        let dep = pkg
            .deps
            .iter()
            .find(|dep| dep.alias == alias)
            .ok_or_else(|| {
                invalid(format!(
                    "unknown feature dependency {alias} of {}",
                    pkg.name
                ))
            })?;
        if weak.is_some() && !dep.optional {
            return Err(invalid(format!(
                "weak feature on required dependency {alias}"
            )));
        }
        if weak.is_none() && dep.optional {
            self.optional.insert(alias);
            if pkg.features.contains_key(alias) {
                queue.push(alias);
            }
        }
        self.forwarded.entry(alias).or_default().push(feature);
        Ok(())
    }
}

struct Resolution<'a> {
    packages: &'a Packages<'a>,
    input: &'a WorkspacePlanInput<'a>,
    nodes: HashMap<Domain, Activation>,
    pending: VecDeque<Domain>,
    dev: bool,
}

pub(super) fn resolve(
    input: &WorkspacePlanInput<'_>,
    packages: &Packages<'_>,
) -> Result<HashMap<Domain, Activation>, CrabinaryError> {
    let dev = input.command == PlanCommand::Test
        || input.options.targets.iter().any(|t| {
            matches!(
                t,
                TargetSelection::Test(_)
                    | TargetSelection::Example(_)
                    | TargetSelection::Bench(_)
                    | TargetSelection::All
            )
        });
    let mut resolution = Resolution {
        packages,
        input,
        nodes: HashMap::new(),
        pending: VecDeque::new(),
        dev,
    };
    resolution.seed()?;
    while let Some(domain) = resolution.pending.pop_front() {
        resolution.propagate(domain)?;
    }
    Ok(resolution.nodes)
}

impl Resolution<'_> {
    fn seed(&mut self) -> Result<(), CrabinaryError> {
        let mut found = HashSet::new();
        for &id in &self.packages.selected {
            let pkg = &self.packages.entries[id];
            let mut requested = BTreeSet::new();
            if self.input.all_features {
                requested.extend(pkg.features.keys().cloned());
            }
            if !self.input.no_default_features && pkg.features.contains_key("default") {
                requested.insert("default".to_owned());
            }
            for &item in self.input.features {
                if let Some(feature) = self.root_feature(pkg, item) {
                    found.insert(item);
                    requested.insert(feature.to_owned());
                }
            }
            let mut domains = pkg
                .targets
                .iter()
                .filter(|target| target.kind != TargetKind::BuildScript)
                .map(|target| Domain::root(id, target.kind));
            if let Some(first) = domains.next() {
                if let Some(other) = domains.find(|&domain| domain != first) {
                    self.activate(other, requested.clone());
                }
                self.activate(first, requested);
            }
        }
        if let Some(feature) = self
            .input
            .features
            .iter()
            .find(|item| !found.contains(**item))
        {
            return Err(invalid(format!("no selected package provides {feature}")));
        }
        Ok(())
    }

    fn root_feature<'a>(&self, pkg: &Package, item: &'a str) -> Option<&'a str> {
        if let Some((package, feature)) = item.split_once('/') {
            if self
                .packages
                .selected
                .iter()
                .any(|&id| self.packages.entries[id].name == package)
            {
                return (pkg.name == package).then_some(feature);
            }
            return pkg
                .deps
                .iter()
                .any(|dep| dep.alias == package.trim_end_matches('?'))
                .then_some(item);
        }
        pkg.features.contains_key(item).then_some(item)
    }

    fn activate(&mut self, domain: Domain, mut requested: BTreeSet<String>) {
        let opposite = Domain {
            host: !domain.host,
            ..domain
        };
        if self.packages.resolver == 1
            && let Some(other) = self.nodes.get_mut(&opposite)
        {
            let before = other.requested.len();
            other.requested.extend(requested.iter().cloned());
            if other.requested.len() != before {
                self.pending.push_back(opposite);
            }
            requested.extend(other.requested.iter().cloned());
        }
        let new = !self.nodes.contains_key(&domain);
        let node = self.nodes.entry(domain).or_default();
        let before = node.requested.len();
        node.requested.append(&mut requested);
        if new || before != node.requested.len() {
            self.pending.push_back(domain);
        }
    }

    fn propagate(&mut self, domain: Domain) -> Result<(), CrabinaryError> {
        let pkg = &self.packages.entries[domain.package];
        let node = &self.nodes[&domain];
        let expanded = Expansion::expand(pkg, &node.requested)?;
        let mut next = Vec::new();
        let mut edges = Vec::new();
        for (idx, dep) in pkg.deps.iter().enumerate() {
            if (dep.optional && !expanded.optional.contains(dep.alias.as_str()))
                || (dep.kind == DepKind::Dev && !self.packages.selected.contains(&domain.package))
            {
                continue;
            }
            let scheduled = self.active(domain, dep)?;
            if !scheduled && self.packages.resolver != 1 {
                continue;
            }
            let id = self.packages.dependency(pkg, dep)?;
            let child = &self.packages.entries[id];
            let lib = child.lib().ok_or_else(|| {
                invalid(format!("dependency {} has no library target", child.name))
            })?;
            let host = dep.kind == DepKind::Build
                || domain.host
                || child.targets[lib].kind == TargetKind::ProcMacro;
            let child_domain = Domain { package: id, host };
            let mut requested: BTreeSet<_> = dep.features.iter().cloned().collect();
            if dep.default_features && child.features.contains_key("default") {
                requested.insert("default".to_owned());
            }
            if let Some(forwarded) = expanded.forwarded.get(dep.alias.as_str()) {
                requested.extend(forwarded.iter().map(|item| (*item).to_owned()));
            }
            if scheduled {
                edges.push((idx, child_domain));
            }
            next.push((child_domain, requested));
        }
        let features = expanded.features.into_iter().map(str::to_owned).collect();
        let node = self.nodes.entry(domain).or_default();
        node.features = features;
        node.edges = edges;
        for (child, requested) in next {
            self.activate(child, requested);
        }
        Ok(())
    }

    fn active(&self, domain: Domain, dep: &Dependency) -> Result<bool, CrabinaryError> {
        let pkg = &self.packages.entries[domain.package];
        if dep.kind == DepKind::Dev
            && (!self.dev
                || (domain.host
                    && !pkg
                        .targets
                        .iter()
                        .any(|target| target.kind == TargetKind::ProcMacro)))
        {
            return Ok(false);
        }
        if dep.kind == DepKind::Build && pkg.script().is_none() {
            return Ok(false);
        }
        let Some(condition) = &dep.condition else {
            return Ok(true);
        };
        let input = self.input;
        if domain.host || dep.kind == DepKind::Build {
            matches_platform(condition, input.host_triple, input.options.host_cfg)
        } else {
            matches_platform(condition, input.target_triple, input.options.target_cfg)
        }
    }
}
