use super::targets::{Discovery, Target, normalized};
use super::{
    CrabinaryError, Lockfile, Path, PathBuf, TomlArena, TomlDoc, TomlLimits, TomlNode,
    TomlValueKind, WorkspacePlanInput, manifest_err, read_bool, read_string, read_string_array,
};
use crate::plan::lock::is_valid_semver;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[cfg(test)]
mod tests;

#[derive(Clone)]
struct GitSource {
    url: String,
    reference: Option<(&'static str, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DepKind {
    #[default]
    Normal,
    Build,
    Dev,
}

#[derive(Clone, Default)]
pub(super) struct Dependency {
    pub alias: String,
    pub package: String,
    pub optional: bool,
    pub default_features: bool,
    pub features: Vec<String>,
    pub condition: Option<String>,
    pub kind: DepKind,
    path: Option<PathBuf>,
    requirement: Option<String>,
    git: Option<GitSource>,
    registry: Option<String>,
}

pub(super) struct Package {
    pub name: String,
    pub version: String,
    pub edition: String,
    pub source: Option<String>,
    pub dir: PathBuf,
    pub links: Option<String>,
    pub lints: Option<Rc<[String]>>,
    pub check_cfg: [String; 4],
    pub targets: Vec<Target>,
    pub deps: Vec<Dependency>,
    pub features: BTreeMap<String, Vec<String>>,
    pub member: bool,
    pub default_run: Option<String>,
    pub lock_index: Option<usize>,
}

impl Package {
    pub fn lib(&self) -> Option<usize> {
        self.targets.iter().position(|t| t.kind.is_lib())
    }
    pub fn script(&self) -> Option<usize> {
        self.targets
            .iter()
            .position(|t| t.kind == super::TargetKind::BuildScript)
    }
}

pub(super) struct Packages<'a> {
    pub entries: Vec<Package>,
    pub selected: Vec<usize>,
    pub resolver: u8,
    pub files: BTreeSet<PathBuf>,
    pub lock: &'a Lockfile,
    workspace_root: PathBuf,
    names: HashMap<String, Vec<usize>>,
    registries: HashMap<String, String>,
}

#[derive(Default)]
struct WorkspaceMeta {
    version: Option<String>,
    edition: Option<String>,
    lints: Option<Rc<[String]>>,
    workspace_deps: HashMap<String, Dependency>,
}

fn string(
    path: &Path,
    table: TomlNode<'_>,
    key: &str,
    scratch: &mut String,
) -> Result<Option<String>, CrabinaryError> {
    table
        .get(key)
        .map(|node| read_string(path, node, scratch))
        .transpose()
}

fn parse_workspace_meta(path: &Path, doc: TomlDoc<'_>) -> Result<WorkspaceMeta, CrabinaryError> {
    let mut meta = WorkspaceMeta::default();
    let Some(ws) = doc.root().get("workspace") else {
        return Ok(meta);
    };
    if !ws.is_table() {
        return Err(manifest_err(
            path,
            ws.line(),
            "`[workspace]` must be a table".to_owned(),
        ));
    }
    meta.lints = super::lints::parse(path, ws.get("lints"), None)?;
    let mut scratch = String::new();
    if let Some(pkg) = ws.get("package") {
        if let Some(ver) = pkg.get("version") {
            meta.version = Some(read_string(path, ver, &mut scratch)?);
        }
        if let Some(ed) = pkg.get("edition") {
            meta.edition = Some(read_string(path, ed, &mut scratch)?);
        }
    }
    if let Some(deps) = ws.get("dependencies") {
        for entry in deps.children() {
            let spec = parse_dep_entry(path, entry, None, &mut scratch)?;
            if spec.optional {
                return Err(manifest_err(
                    path,
                    entry.line(),
                    "optional workspace dependency".to_owned(),
                ));
            }
            meta.workspace_deps.insert(entry.key().to_owned(), spec);
        }
    }
    Ok(meta)
}

fn resolve_inherited_str(
    path: &Path,
    node: Option<TomlNode<'_>>,
    ws_val: Option<&str>,
    field: &str,
    scratch: &mut String,
) -> Result<Option<String>, CrabinaryError> {
    let Some(n) = node else {
        return Ok(None);
    };
    if n.kind() == TomlValueKind::String {
        return read_string(path, n, scratch).map(Some);
    }
    if n.is_table()
        && let Some(ws) = n.get("workspace")
        && ws.as_bool() == Some(true)
    {
        let val = ws_val.ok_or_else(|| {
            manifest_err(
                path,
                n.line(),
                format!("`{field}.workspace = true` missing in `[workspace.package]`"),
            )
        })?;
        return Ok(Some(val.to_owned()));
    }
    Err(manifest_err(
        path,
        n.line(),
        format!("invalid `package.{field}`"),
    ))
}

fn parse_features_table(
    path: &Path,
    table_opt: Option<TomlNode<'_>>,
    scratch: &mut String,
) -> Result<BTreeMap<String, Vec<String>>, CrabinaryError> {
    let mut out = BTreeMap::new();
    let Some(table) = table_opt else {
        return Ok(out);
    };
    if !table.is_table() {
        return Err(manifest_err(
            path,
            table.line(),
            "`[features]` must be a table".to_owned(),
        ));
    }
    for entry in table.children() {
        let items = read_string_array(path, entry, entry.key(), scratch)?;
        out.insert(entry.key().to_owned(), items);
    }
    Ok(out)
}

fn git_source(
    path: &Path,
    entry: TomlNode<'_>,
    scratch: &mut String,
) -> Result<Option<GitSource>, CrabinaryError> {
    let invalid = || {
        manifest_err(
            path,
            entry.line(),
            format!("invalid or conflicting git source for {}", entry.key()),
        )
    };
    let mut selectors = ["rev", "branch", "tag"]
        .into_iter()
        .filter_map(|key| entry.get(key).map(|node| (key, node)));
    let selector = selectors.next();
    let Some(url) = string(path, entry, "git", scratch)? else {
        return if selector.is_none() {
            Ok(None)
        } else {
            Err(invalid())
        };
    };
    if url.is_empty()
        || url.contains(['?', '#'])
        || selectors.next().is_some()
        || ["workspace", "path", "registry"]
            .into_iter()
            .any(|key| entry.get(key).is_some())
    {
        return Err(invalid());
    }
    let reference = if let Some((key, node)) = selector {
        let value = read_string(path, node, scratch)?;
        if value.is_empty()
            || value.contains(char::is_whitespace)
            || value.contains(char::is_control)
        {
            return Err(invalid());
        }
        Some((key, value))
    } else {
        None
    };
    Ok(Some(GitSource { url, reference }))
}

fn parse_dep_entry(
    path: &Path,
    entry: TomlNode<'_>,
    workspace: Option<(&WorkspaceMeta, &str)>,
    scratch: &mut String,
) -> Result<Dependency, CrabinaryError> {
    let alias = entry.key();
    let git = git_source(path, entry, scratch)?;
    let (mut dep, additive_defaults) = if let Some(inherited) = entry.get("workspace") {
        if inherited.as_bool() != Some(true) {
            return Err(manifest_err(
                path,
                entry.line(),
                "workspace must be true".to_owned(),
            ));
        }
        let missing = || {
            manifest_err(
                path,
                entry.line(),
                format!("missing workspace dependency {alias}"),
            )
        };
        let (ws, edition) = workspace.ok_or_else(missing)?;
        let base = ws.workspace_deps.get(alias).ok_or_else(missing)?;
        (base.clone(), edition != "2024")
    } else {
        let mut dep = Dependency {
            alias: alias.to_owned(),
            package: alias.to_owned(),
            default_features: true,
            ..Dependency::default()
        };
        if entry.kind() == TomlValueKind::String {
            dep.requirement = Some(read_string(path, entry, scratch)?);
            return Ok(dep);
        }
        if !entry.is_table() {
            return Err(manifest_err(
                path,
                entry.line(),
                format!("invalid dependency {alias}"),
            ));
        }
        if let Some(name) = string(path, entry, "package", scratch)? {
            dep.package = name;
        }
        let dir = path.parent().unwrap_or(Path::new(""));
        dep.path = string(path, entry, "path", scratch)?.map(|p| normalized(&dir.join(p)));
        dep.requirement = string(path, entry, "version", scratch)?;
        dep.git = git;
        dep.registry = string(path, entry, "registry", scratch)?;
        if dep.path.is_none() && dep.requirement.is_none() && dep.git.is_none() {
            return Err(manifest_err(
                path,
                entry.line(),
                format!("dependency {alias} needs a version, git or path"),
            ));
        }
        (dep, false)
    };
    if let Some(node) = entry
        .get("default-features")
        .or_else(|| entry.get("default_features"))
    {
        let enabled = read_bool(path, node, "default-features")?;
        dep.default_features = enabled || (additive_defaults && dep.default_features);
    }
    if let Some(node) = entry.get("optional") {
        dep.optional = read_bool(path, node, "optional")?;
    }
    if let Some(node) = entry.get("features") {
        dep.features
            .extend(read_string_array(path, node, "features", scratch)?);
    }
    Ok(dep)
}

struct Manifest<'a> {
    path: &'a Path,
    doc: TomlDoc<'a>,
    ws: &'a WorkspaceMeta,
    files: &'a BTreeSet<PathBuf>,
    source: Option<&'a str>,
}

impl Manifest<'_> {
    fn dependencies(&self, edition: &str) -> Result<Vec<Dependency>, CrabinaryError> {
        let mut out = Vec::new();
        let root = self.doc.root();
        self.sections(edition, root, None, &mut out)?;
        if let Some(targets) = root.get("target") {
            for table in targets.children() {
                self.sections(edition, table, Some(table.key()), &mut out)?;
            }
        }
        Ok(out)
    }
    fn sections(
        &self,
        edition: &str,
        root: TomlNode<'_>,
        condition: Option<&str>,
        out: &mut Vec<Dependency>,
    ) -> Result<(), CrabinaryError> {
        let mut scratch = String::new();
        for (section, kind) in [
            ("dependencies", DepKind::Normal),
            ("build-dependencies", DepKind::Build),
            ("dev-dependencies", DepKind::Dev),
            ("build_dependencies", DepKind::Build),
            ("dev_dependencies", DepKind::Dev),
        ] {
            let Some(table) = root.get(section) else {
                continue;
            };
            if !table.is_table() {
                return Err(manifest_err(
                    self.path,
                    table.line(),
                    format!("expected {section} table"),
                ));
            }
            for entry in table.children() {
                let mut dep =
                    parse_dep_entry(self.path, entry, Some((self.ws, edition)), &mut scratch)?;
                dep.kind = kind;
                dep.condition = condition.map(str::to_owned);
                out.push(dep);
            }
        }
        Ok(())
    }
    fn package(&self, capped: Option<&Rc<[String]>>) -> Result<Package, CrabinaryError> {
        let path = self.path;
        let dir = path.parent().unwrap_or(Path::new(""));
        let root = self.doc.root();
        let pkg = root
            .get("package")
            .ok_or_else(|| manifest_err(path, 1, "missing package table".to_owned()))?;
        let mut scratch = String::new();
        let name = string(path, pkg, "name", &mut scratch)?
            .ok_or_else(|| manifest_err(path, 1, "missing package name".to_owned()))?;
        if !super::valid_artifact_name(&name) {
            return Err(manifest_err(
                path,
                1,
                format!("invalid package name {name}"),
            ));
        }
        let version = resolve_inherited_str(
            path,
            pkg.get("version"),
            self.ws.version.as_deref(),
            "version",
            &mut scratch,
        )?
        .unwrap_or_else(|| "0.0.0".to_owned());
        let edition = resolve_inherited_str(
            path,
            pkg.get("edition"),
            self.ws.edition.as_deref(),
            "edition",
            &mut scratch,
        )?
        .unwrap_or_else(|| "2015".to_owned());
        if !is_valid_semver(&version)
            || !matches!(edition.as_str(), "2015" | "2018" | "2021" | "2024")
        {
            return Err(manifest_err(
                path,
                1,
                format!("invalid package version {version} or edition {edition}"),
            ));
        }
        let targets = Discovery {
            manifest: path,
            dir,
            files: self.files,
            package: &name,
            edition: &edition,
            root,
            pkg,
        }
        .discover()?;
        let deps = self.dependencies(&edition)?;
        let mut features = parse_features_table(path, root.get("features"), &mut scratch)?;
        let explicit: HashSet<_> = features
            .values()
            .flatten()
            .filter_map(|feat| feat.strip_prefix("dep:").map(str::to_owned))
            .collect();
        for dep in &deps {
            if dep.optional && !explicit.contains(&dep.alias) {
                features
                    .entry(dep.alias.clone())
                    .or_insert_with(|| vec![format!("dep:{}", dep.alias)]);
            }
        }
        let links = string(path, pkg, "links", &mut scratch)?;
        let default_run = string(path, pkg, "default-run", &mut scratch)?;
        Ok(Package {
            name,
            version,
            edition,
            source: self.source.map(str::to_owned),
            dir: dir.to_path_buf(),
            links,
            lints: match capped {
                Some(flags) => Some(Rc::clone(flags)),
                None => super::lints::parse(path, root.get("lints"), self.ws.lints.as_ref())?,
            },
            check_cfg: super::lints::check_cfg(features.keys()),
            targets,
            deps,
            features,
            member: false,
            default_run,
            lock_index: None,
        })
    }
}

impl<'a> Packages<'a> {
    pub fn parse(
        input: &WorkspacePlanInput<'_>,
        doc: TomlDoc<'_>,
        lock: &'a Lockfile,
    ) -> Result<Self, CrabinaryError> {
        let path = Path::new("Cargo.toml");
        let ws = parse_workspace_meta(path, doc)?;
        let mut packages = Self {
            entries: Vec::new(),
            selected: Vec::new(),
            resolver: 1,
            files: input
                .files
                .iter()
                .map(|p| normalized(Path::new(p)))
                .collect(),
            lock,
            registries: input
                .config
                .registries
                .iter()
                .map(|&(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            workspace_root: normalized(Path::new(input.workspace_root)),
            names: HashMap::new(),
        };
        if doc.root().get("package").is_some() {
            let mut root = Manifest {
                path,
                doc,
                ws: &ws,
                files: &packages.files,
                source: None,
            }
            .package(None)?;
            root.member = true;
            packages.insert(root)?;
        }
        let empty = WorkspaceMeta::default();
        let mut capped = None;
        let mut arena = TomlArena::new();
        for (file, text, source, workspace) in input
            .member_manifests
            .iter()
            .map(|&(path, text)| (path, text, None, Some(&ws)))
            .chain(
                input
                    .dependency_manifests
                    .iter()
                    .map(|d| (d.path, d.text, d.source, None)),
            )
        {
            let file = normalized(Path::new(file));
            let doc = TomlDoc::parse_into(text, TomlLimits::CARGO, &mut arena)
                .map_err(|e| manifest_err(&file, 1, e.to_string()))?;
            let cap = source.map(|_| {
                &*capped
                    .get_or_insert_with(|| Rc::from(["--cap-lints".to_owned(), "allow".to_owned()]))
            });
            let mut pkg = Manifest {
                path: &file,
                doc,
                ws: workspace.unwrap_or(&empty),
                files: &packages.files,
                source,
            }
            .package(cap)?;
            pkg.member = workspace.is_some();
            packages.insert(pkg)?;
        }
        packages.select(input, doc)?;
        Ok(packages)
    }

    fn insert(&mut self, mut pkg: Package) -> Result<(), CrabinaryError> {
        let ids = self.names.entry(pkg.name.clone()).or_default();
        let root = &self.workspace_root;
        let identity = |p: &Package| {
            p.source == pkg.source
                && p.version == pkg.version
                && (p.source.is_some() || same_package_dir(root, &p.dir, &pkg.dir))
        };
        if ids
            .iter()
            .any(|&id| identity(&self.entries[id]) || (pkg.member && self.entries[id].member))
        {
            return Err(manifest_err(
                &pkg.dir.join("Cargo.toml"),
                1,
                format!("duplicate package {}", pkg.name),
            ));
        }
        pkg.lock_index =
            self.lock.packages.iter().position(|p| {
                p.name == pkg.name && p.source == pkg.source && p.version == pkg.version
            });
        if !self.lock.packages.is_empty() && pkg.lock_index.is_none() {
            return Err(lock_error(format!(
                "{} {} does not match the supplied lockfile",
                pkg.name, pkg.version
            )));
        }
        ids.push(self.entries.len());
        self.entries.push(pkg);
        Ok(())
    }

    fn select(
        &mut self,
        input: &WorkspacePlanInput<'_>,
        doc: TomlDoc<'_>,
    ) -> Result<(), CrabinaryError> {
        let root = doc.root();
        let workspace = root.get("workspace");
        let path = Path::new("Cargo.toml");
        let mut scratch = String::new();
        let resolver = workspace
            .and_then(|w| w.get("resolver"))
            .or_else(|| root.get("package").and_then(|p| p.get("resolver")))
            .map(|n| read_string(path, n, &mut scratch))
            .transpose()?;
        let edition = self
            .entries
            .first()
            .filter(|p| p.dir.as_os_str().is_empty())
            .map(|p| p.edition.as_str());
        self.resolver = match resolver.as_deref() {
            Some("1") => 1,
            Some("2") => 2,
            Some("3") => 3,
            Some(other) => {
                return Err(manifest_err(
                    path,
                    1,
                    format!("unsupported resolver {other}"),
                ));
            }
            None => match edition {
                Some("2024") => 3,
                Some("2021") => 2,
                _ => 1,
            },
        };
        let defaults = if let Some(workspace) = workspace {
            self.workspace_selection(workspace, &mut scratch)?
        } else {
            None
        };
        let requested = input.package_filter;
        if requested.is_empty() {
            for (idx, pkg) in self.entries.iter().enumerate() {
                let selected = defaults.as_ref().map_or_else(
                    || pkg.member && (edition.is_none() || pkg.dir.as_os_str().is_empty()),
                    |members| members[idx],
                );
                if selected {
                    self.selected.push(idx);
                }
            }
        } else {
            for &name in requested {
                let idx = self
                    .names
                    .get(name)
                    .and_then(|ids| ids.iter().copied().find(|&id| self.entries[id].member))
                    .ok_or_else(|| {
                        manifest_err(path, 1, format!("unknown workspace package {name}"))
                    })?;
                if !self.selected.contains(&idx) {
                    self.selected.push(idx);
                }
            }
        }
        if self.selected.is_empty() {
            return Err(manifest_err(
                path,
                1,
                "no selected workspace members".to_owned(),
            ));
        }
        Ok(())
    }

    fn workspace_selection(
        &self,
        workspace: TomlNode<'_>,
        scratch: &mut String,
    ) -> Result<Option<Vec<bool>>, CrabinaryError> {
        let members = workspace.get("members");
        let defaults = workspace.get("default-members");
        if members.is_none() && defaults.is_none() {
            return Ok(None);
        }
        let path = Path::new("Cargo.toml");
        let root = &self.workspace_root;
        let mut dirs = BTreeMap::new();
        for (idx, pkg) in self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, pkg)| pkg.member)
        {
            dirs.insert(member_key(root, &pkg.dir), Some(idx));
        }
        if let Some(members) = members {
            let excluded: Vec<_> = workspace
                .get("exclude")
                .map(|n| read_string_array(path, n, "exclude", scratch))
                .transpose()?
                .unwrap_or_default()
                .iter()
                .map(|s| normalized(Path::new(s)))
                .collect();
            for member in read_string_array(path, members, "members", scratch)? {
                if is_glob(&member) {
                    continue;
                }
                let dir = normalized(Path::new(&member));
                let key = member_key(root, &dir);
                if dirs.contains_key(key) || excluded.iter().any(|p| member_key(root, p) == key) {
                    continue;
                }
                return Err(manifest_err(
                    path,
                    1,
                    format!("missing workspace member {member}"),
                ));
            }
        }
        let Some(defaults) = defaults else {
            return Ok(None);
        };
        let defaults = read_string_array(path, defaults, "default-members", scratch)?;
        if defaults.iter().any(|s| is_glob(s)) {
            let files = self.files.iter().filter_map(|file| file.parent());
            let manifests = self.entries.iter().map(|pkg| pkg.dir.as_path());
            for ancestor in files
                .chain(manifests)
                .filter_map(|dir| workspace_dir(root, dir))
                .flat_map(Path::ancestors)
            {
                dirs.entry(ancestor).or_default();
            }
        }
        let mut selected = vec![false; self.entries.len()];
        for default in &defaults {
            select_default(root, default, &dirs, &mut selected)?;
        }
        Ok(Some(selected))
    }

    pub fn dependency(&self, owner: &Package, dep: &Dependency) -> Result<usize, CrabinaryError> {
        let mut matched = None;
        let locked = owner
            .lock_index
            .map(|idx| &self.lock.packages[idx].dependencies);
        for &idx in self.names.get(&dep.package).into_iter().flatten() {
            let pkg = &self.entries[idx];
            if let Some(edges) = locked
                && !edges
                    .iter()
                    .any(|edge| Some(edge.package_index) == pkg.lock_index)
            {
                continue;
            }
            if !dep.matches_source(pkg, self) {
                continue;
            }
            if let Some(requirement) = &dep.requirement
                && !super::versions::matches(requirement, &pkg.version)?
            {
                continue;
            }
            if matched.replace(idx).is_some() {
                return Err(lock_error(format!(
                    "ambiguous dependency {} of {}",
                    dep.alias, owner.name
                )));
            }
        }
        matched.ok_or_else(|| {
            lock_error(format!(
                "no matching discovered manifest or lock edge for {} ({}) of {}",
                dep.alias, dep.package, owner.name
            ))
        })
    }
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?', '['])
}

fn select_default(
    root: &Path,
    default: &str,
    dirs: &BTreeMap<&Path, Option<usize>>,
    selected: &mut [bool],
) -> Result<(), CrabinaryError> {
    let path = Path::new("Cargo.toml");
    let pattern = Path::new(default);
    let glob = is_glob(default);
    if default.is_empty()
        || default.contains("**")
        || pattern.is_absolute()
        || (glob && pattern.iter().any(|part| part == ".."))
    {
        return Err(manifest_err(
            path,
            1,
            format!("unsupported default member {default}"),
        ));
    }
    let pattern = normalized(pattern);
    let missing = || manifest_err(path, 1, format!("no workspace member matches {default}"));
    if !glob {
        let idx = dirs
            .get(member_key(root, &pattern))
            .copied()
            .flatten()
            .ok_or_else(missing)?;
        selected[idx] = true;
        return Ok(());
    }
    let mut found = false;
    for (&dir, &member) in dirs {
        if dir.is_absolute() || !member_matches(&pattern, dir) {
            continue;
        }
        let Some(idx) = member else {
            return Err(manifest_err(
                path,
                1,
                format!(
                    "default member {} via {default} is not a workspace member",
                    dir.display()
                ),
            ));
        };
        selected[idx] = true;
        found = true;
    }
    if !found {
        return Err(missing());
    }
    Ok(())
}

fn member_key<'a>(root: &Path, dir: &'a Path) -> &'a Path {
    workspace_dir(root, dir).unwrap_or(dir)
}

fn same_package_dir(root: &Path, left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    if !left.starts_with("..") && !right.starts_with("..") {
        return left.is_absolute() != right.is_absolute()
            && member_key(root, left) == member_key(root, right);
    }
    let (Some((left_base, left)), Some((right_base, right))) =
        (anchored_dir(root, left), anchored_dir(root, right))
    else {
        return false;
    };
    left_base
        .components()
        .chain(left.components())
        .eq(right_base.components().chain(right.components()))
}

fn anchored_dir<'r, 'd>(mut base: &'r Path, mut dir: &'d Path) -> Option<(&'r Path, &'d Path)> {
    if dir.is_absolute() {
        return Some((Path::new(""), dir));
    }
    while let Ok(rest) = dir.strip_prefix("..") {
        if base.file_name().is_some() {
            base = base.parent()?;
        } else if base.is_relative() {
            return None;
        }
        dir = rest;
    }
    Some((base, dir))
}

fn workspace_dir<'a>(root: &Path, dir: &'a Path) -> Option<&'a Path> {
    if dir.is_absolute() {
        return dir
            .strip_prefix(root)
            .ok()
            .filter(|path| path.is_relative());
    }
    if !dir.starts_with("..") {
        return Some(dir);
    }
    let (base, dir) = anchored_dir(root, dir)?;
    let reentry = root.strip_prefix(base).ok()?;
    dir.strip_prefix(reentry).ok()
}

fn member_matches(pattern: &Path, path: &Path) -> bool {
    let mut parts = path.iter();
    for component in pattern {
        let Some(part) = parts.next() else {
            return false;
        };
        let (Some(glob), Some(name)) = (component.to_str(), part.to_str()) else {
            return false;
        };
        if name == ".." || !component_matches(glob, name) {
            return false;
        }
    }
    parts.next().is_none()
}

fn component_matches(glob: &str, name: &str) -> bool {
    let mut pattern = glob.chars();
    let mut text = name.chars();
    let mut star = None;
    while !text.as_str().is_empty() {
        let token = pattern.next();
        if token == Some('*') {
            star = Some((pattern.clone(), text.clone()));
            continue;
        }
        let c = text.next();
        let matched = match token {
            Some('?') => true,
            Some('[') => {
                let Some((class, rest)) = pattern.as_str().split_once(']') else {
                    return false;
                };
                pattern = rest.chars();
                c.is_some_and(|c| class_matches(class, c))
            }
            literal => literal == c,
        };
        if !matched {
            let Some((suffix, retry)) = &mut star else {
                return false;
            };
            let _ = retry.next();
            pattern = suffix.clone();
            text = retry.clone();
        }
    }
    matches!(pattern.as_str(), "" | "*")
}

fn class_matches(class: &str, c: char) -> bool {
    let negated = class.starts_with('!');
    let mut items = class.strip_prefix('!').unwrap_or(class).chars();
    if items.as_str().is_empty() {
        return false;
    }
    let mut matched = false;
    while let Some(first) = items.next() {
        let mut range = items.clone();
        if range.next() == Some('-')
            && let Some(last) = range.next()
        {
            if last < first {
                return false;
            }
            matched |= (first..=last).contains(&c);
            items = range;
        } else {
            matched |= c == first;
        }
    }
    matched != negated
}

fn lock_error(message: String) -> CrabinaryError {
    CrabinaryError::Lockfile {
        path: PathBuf::from("Cargo.lock"),
        message,
    }
}

impl GitSource {
    fn matches(&self, source: &str, lock_format: u32) -> bool {
        let Some((suffix, commit)) = source
            .strip_prefix("git+")
            .and_then(|s| s.strip_prefix(&self.url))
            .and_then(|s| s.split_once('#'))
        else {
            return false;
        };
        let Some((kind, reference)) = &self.reference else {
            return suffix.is_empty();
        };
        let Some((key, value)) = suffix.strip_prefix('?').and_then(|q| q.split_once('=')) else {
            return false;
        };
        if key != *kind || value.contains('&') {
            return false;
        }
        if key == "rev"
            && matches!(reference.len(), 40 | 64)
            && reference.bytes().all(|b| b.is_ascii_hexdigit())
            && !commit.eq_ignore_ascii_case(reference)
        {
            return false;
        }
        if lock_format < 4 {
            return !value.contains(['%', '+']) && value == reference;
        }
        let mut encoded = value.bytes();
        let hex = |b: u8| char::from(b).to_digit(16);
        reference.bytes().all(|byte| match encoded.next() {
            Some(b'%') => {
                encoded.next().and_then(hex) == Some(u32::from(byte >> 4))
                    && encoded.next().and_then(hex) == Some(u32::from(byte & 15))
            }
            Some(b'+') | None => false,
            Some(raw) => raw == byte,
        }) && encoded.next().is_none()
    }
}

impl Dependency {
    fn matches_source(&self, pkg: &Package, packages: &Packages<'_>) -> bool {
        if let Some(path) = &self.path {
            let root = &packages.workspace_root;
            return pkg.source.is_none() && same_package_dir(root, &pkg.dir, path);
        }
        let Some(source) = &pkg.source else {
            return false;
        };
        if let Some(git) = &self.git {
            return pkg.lock_index.is_some() && git.matches(source, packages.lock.format_version);
        }
        if let Some(registry) = &self.registry {
            return packages.registries.get(registry) == Some(source);
        }
        if let Some(default) = packages.registries.get("crates-io") {
            return source == default;
        }
        source == "registry+https://github.com/rust-lang/crates.io-index"
    }
}
