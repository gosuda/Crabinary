use std::collections::{BTreeMap, BTreeSet};
use std::path::Component;

use super::{
    CrabinaryError, Path, PathBuf, TargetKind, TomlNode, UnitMode, manifest_err, read_bool,
    read_string, read_string_array,
};

pub(super) fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if out.has_root() || out.file_name().is_some() => {
                out.pop();
            }
            _ => out.push(component.as_os_str()),
        }
    }
    out
}

pub(super) struct Target {
    pub name: String,
    pub kind: TargetKind,
    pub path: PathBuf,
    pub crate_types: Vec<String>,
    pub edition: Option<String>,
    pub test: bool,
    pub doctest: bool,
    pub bench: bool,
    pub test_mode: UnitMode,
    pub requires: Vec<String>,
}

impl Target {
    fn inferred(kind: TargetKind, name: String, path: PathBuf) -> Self {
        let lib = kind.is_lib();
        Self {
            kind,
            name,
            path,
            crate_types: vec![if lib { "lib" } else { "bin" }.to_owned()],
            edition: None,
            test: !matches!(
                kind,
                TargetKind::BuildScript | TargetKind::Example | TargetKind::Bench
            ),
            doctest: lib,
            bench: lib || matches!(kind, TargetKind::Bin | TargetKind::Bench),
            test_mode: UnitMode::Harness,
            requires: Vec::new(),
        }
    }

    fn configure(
        &mut self,
        path: &Path,
        table: TomlNode<'_>,
        scratch: &mut String,
    ) -> Result<(), CrabinaryError> {
        if !table.is_table() {
            return Err(manifest_err(
                path,
                table.line(),
                "expected Cargo target table".to_owned(),
            ));
        }
        for (key, slot) in [
            ("test", &mut self.test),
            ("doctest", &mut self.doctest),
            ("bench", &mut self.bench),
        ] {
            if let Some(node) = table.get(key) {
                *slot = read_bool(path, node, key)?;
            }
        }
        if let Some(node) = table.get("harness")
            && !read_bool(path, node, "harness")?
        {
            self.test_mode = UnitMode::CustomHarness;
        }
        self.edition = table
            .get("edition")
            .map(|n| read_string(path, n, scratch))
            .transpose()?;
        if let Some(node) = table.get("required-features") {
            let requires = read_string_array(path, node, "required-features", scratch)?;
            if !self.kind.is_lib() {
                self.requires = requires;
            }
        }
        if let Some(node) = table.get("crate-type") {
            self.crate_types = read_string_array(path, node, "crate-type", scratch)?;
            if self.crate_types.is_empty() {
                return Err(manifest_err(
                    path,
                    node.line(),
                    "empty crate-type".to_owned(),
                ));
            }
        }
        if table
            .get("proc-macro")
            .map(|node| read_bool(path, node, "proc-macro"))
            .transpose()?
            .unwrap_or(false)
            || self.crate_types.iter().any(|kind| kind == "proc-macro")
        {
            if self.kind != TargetKind::Lib {
                return Err(manifest_err(
                    path,
                    table.line(),
                    "proc-macro must be a library".to_owned(),
                ));
            }
            self.kind = TargetKind::ProcMacro;
            self.crate_types = vec!["proc-macro".to_owned()];
        }
        self.doctest &= self
            .crate_types
            .iter()
            .any(|ty| matches!(ty.as_str(), "lib" | "rlib" | "proc-macro"));
        Ok(())
    }
}

pub(super) struct Discovery<'a> {
    pub manifest: &'a Path,
    pub dir: &'a Path,
    pub files: &'a BTreeSet<PathBuf>,
    pub package: &'a str,
    pub edition: &'a str,
    pub root: TomlNode<'a>,
    pub pkg: TomlNode<'a>,
}

impl Discovery<'_> {
    pub(super) fn discover(&self) -> Result<Vec<Target>, CrabinaryError> {
        let Self {
            manifest: path,
            dir,
            files,
            package: name,
            root,
            ..
        } = *self;
        let mut targets = Vec::new();
        let mut scratch = String::new();
        targets.extend(self.script(&mut scratch)?);
        let mut lib = Target::inferred(
            TargetKind::Lib,
            name.replace('-', "_"),
            dir.join("src/lib.rs"),
        );
        if let Some(table) = root.get("lib") {
            if let Some(node) = table.get("name") {
                lib.name = read_string(path, node, &mut scratch)?;
            }
            if let Some(node) = table.get("path") {
                lib.path = normalized(&dir.join(read_string(path, node, &mut scratch)?));
            }
            lib.configure(path, table, &mut scratch)?;
            targets.push(lib);
        } else if self.auto("autolib", None)? && files.contains(&lib.path) {
            targets.push(lib);
        }
        for (kind, section, auto, folder) in [
            (TargetKind::Bin, "bin", "autobins", "src/bin"),
            (TargetKind::IntegrationTest, "test", "autotests", "tests"),
            (TargetKind::Example, "example", "autoexamples", "examples"),
            (TargetKind::Bench, "bench", "autobenches", "benches"),
        ] {
            let entries = root.get(section);
            self.named((kind, folder, auto), entries, &mut targets)?;
        }
        if targets.iter().all(|t| t.kind == TargetKind::BuildScript) {
            return Err(manifest_err(
                path,
                1,
                format!("no discovered Cargo targets for {name}"),
            ));
        }
        Ok(targets)
    }

    fn script(&self, scratch: &mut String) -> Result<Option<Target>, CrabinaryError> {
        let Self {
            manifest: path,
            dir,
            files,
            pkg,
            ..
        } = *self;
        let default_build = dir.join("build.rs");
        let build = match pkg.get("build") {
            Some(node) if node.as_bool() == Some(false) => None,
            Some(node) if node.as_bool() != Some(true) => {
                Some(normalized(&dir.join(read_string(path, node, scratch)?)))
            }
            Some(_) => Some(default_build),
            None => files.contains(&default_build).then_some(default_build),
        };
        if let Some(script) = build {
            let stem = script
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| manifest_err(path, 1, "invalid build script name".to_owned()))?;
            return Ok(Some(Target::inferred(
                TargetKind::BuildScript,
                format!("build-script-{stem}"),
                script,
            )));
        }
        Ok(None)
    }
    fn auto(&self, field: &str, explicit: Option<TomlNode<'_>>) -> Result<bool, CrabinaryError> {
        self.pkg
            .get(field)
            .map(|node| read_bool(self.manifest, node, field))
            .transpose()
            .map(|value| value.unwrap_or(explicit.is_none() || self.edition != "2015"))
    }

    fn candidates(
        &self,
        kind: TargetKind,
        folder: &str,
    ) -> Result<BTreeMap<String, PathBuf>, CrabinaryError> {
        let mut paths = BTreeMap::new();
        let main = self.dir.join("src/main.rs");
        if kind == TargetKind::Bin && self.files.contains(&main) {
            paths.insert(self.package.to_owned(), main);
        }
        let prefix = self.dir.join(folder);
        for path in self.files.range(prefix.clone()..) {
            let Ok(rel) = path.strip_prefix(&prefix) else {
                break;
            };
            let mut parts = rel.iter();
            let Some(first) = parts.next().and_then(|p| p.to_str()) else {
                continue;
            };
            if first.starts_with('.') || parts.clone().nth(1).is_some() {
                continue;
            }
            let name = match parts.next().and_then(|p| p.to_str()) {
                None => first.strip_suffix(".rs"),
                Some("main.rs") => Some(first),
                _ => None,
            };
            if let Some(name) = name
                && paths.insert(name.to_owned(), path.clone()).is_some()
            {
                return Err(manifest_err(
                    self.manifest,
                    1,
                    format!("ambiguous {kind:?} target {name}"),
                ));
            }
        }
        Ok(paths)
    }

    fn named(
        &self,
        (kind, folder, auto): (TargetKind, &str, &str),
        entries: Option<TomlNode<'_>>,
        out: &mut Vec<Target>,
    ) -> Result<(), CrabinaryError> {
        let enabled = self.auto(auto, entries)?;
        if !enabled && entries.is_none() {
            return Ok(());
        }
        let mut paths = self.candidates(kind, folder)?;
        let mut scratch = String::new();
        if let Some(array) = entries {
            if !array.is_array() {
                return Err(manifest_err(
                    self.manifest,
                    array.line(),
                    "expected array of Cargo targets".to_owned(),
                ));
            }
            for table in array.children() {
                let key = table.get("name").ok_or_else(|| {
                    manifest_err(
                        self.manifest,
                        table.line(),
                        "target missing name".to_owned(),
                    )
                })?;
                let name = read_string(self.manifest, key, &mut scratch)?;
                if out.iter().any(|t| t.kind == kind && t.name == name) {
                    return Err(manifest_err(
                        self.manifest,
                        key.line(),
                        format!("duplicate target {name}"),
                    ));
                }
                let path = if let Some(node) = table.get("path") {
                    normalized(
                        &self
                            .dir
                            .join(read_string(self.manifest, node, &mut scratch)?),
                    )
                } else {
                    paths.remove(&name).ok_or_else(|| {
                        manifest_err(
                            self.manifest,
                            key.line(),
                            format!("no discovered source for {kind:?} {name}"),
                        )
                    })?
                };
                paths.retain(|key, candidate| key != &name && candidate != &path);
                let mut target = Target::inferred(kind, name, path);
                target.configure(self.manifest, table, &mut scratch)?;
                out.push(target);
            }
        }
        if enabled {
            out.extend(
                paths
                    .into_iter()
                    .map(|(name, path)| Target::inferred(kind, name, path)),
            );
        }
        Ok(())
    }
}

/// Matches a Cargo target triple or `cfg` condition against compiler facts.
///
/// # Errors
/// Returns an error for invalid conditions or missing `cfg` facts.
pub fn matches_platform(
    condition: &str,
    triple: &str,
    cfg: &[&str],
) -> Result<bool, CrabinaryError> {
    let Some(expr) = condition.strip_prefix("cfg(") else {
        return Ok(condition == triple);
    };
    let fail = || CrabinaryError::InvalidInput {
        context: "target cfg",
        detail: format!("invalid or unsupported target condition {condition} for {triple}"),
    };
    if cfg.is_empty() {
        return Err(CrabinaryError::InvalidInput {
            context: "target cfg",
            detail: format!("missing compiler cfg facts for {triple}"),
        });
    }
    let mut parser = CfgParser { text: expr, cfg };
    let result = parser.expression(0).ok_or_else(fail)?;
    if parser.text.trim() != ")" {
        return Err(fail());
    }
    Ok(result)
}

struct CfgParser<'a> {
    text: &'a str,
    cfg: &'a [&'a str],
}

impl CfgParser<'_> {
    fn consume(&mut self, ch: char) -> bool {
        if let Some(rest) = self.text.trim_start().strip_prefix(ch) {
            self.text = rest;
            true
        } else {
            false
        }
    }

    fn compound(&mut self, name: &str, depth: usize) -> Option<bool> {
        let mut matched = match name {
            "all" => true,
            "any" | "not" => false,
            _ => return None,
        };
        let mut count = 0;
        while !self.consume(')') {
            let child = self.expression(depth + 1)?;
            count += 1;
            matched = if name == "all" {
                matched && child
            } else {
                matched || child
            };
            if !self.consume(',') {
                if !self.consume(')') {
                    return None;
                }
                break;
            }
        }
        if name == "not" {
            (count == 1).then_some(!matched)
        } else {
            Some(matched)
        }
    }
    fn expression(&mut self, depth: usize) -> Option<bool> {
        if depth > 64 {
            return None;
        }
        let text = self.text.trim_start();
        let end = text.find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')?;
        if end == 0 {
            return None;
        }
        let (name, rest) = text.split_at(end);
        self.text = rest;
        if self.consume('(') {
            return self.compound(name, depth);
        }
        if !self.consume('=') {
            return Some(self.cfg.contains(&name));
        }
        if !self.consume('"') {
            return None;
        }
        let (value, tail) = self.text.split_once('"')?;
        self.text = tail;
        Some(self.cfg.iter().any(|fact| {
            fact.split_once('=')
                .is_some_and(|(key, v)| key == name && v.strip_circumfix('"', '"') == Some(value))
        }))
    }
}

#[cfg(test)]
mod tests;
