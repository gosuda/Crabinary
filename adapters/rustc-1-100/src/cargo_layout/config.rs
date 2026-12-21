use std::fs;
use std::path::{Path, PathBuf};

use crabinary_engine::error::CrabinaryError;
use crabinary_engine::plan::{TomlArena, TomlDoc, TomlLimits, TomlNode};

use super::sources::{Sources, invalid};

pub(super) struct CargoConfig {
    pub workspace: PathBuf,
    pub files: Vec<String>,
    pub target_dir: PathBuf,
    pub sources: Sources,
}

impl CargoConfig {
    pub(super) fn discover(invocation: &Path, home: &Path) -> Result<Self, CrabinaryError> {
        let workspace = workspace_directory(invocation)?;
        let mut config = Self {
            target_dir: workspace.join("target"),
            workspace,
            files: Vec::new(),
            sources: Sources::default(),
        };
        let mut hierarchy = Vec::new();
        for dir in invocation
            .ancestors()
            .map(|path| path.join(".cargo"))
            .chain(std::iter::once(home.to_owned()))
        {
            if let Some(path) = ["config", "config.toml"]
                .into_iter()
                .map(|name| dir.join(name))
                .find(|path| path.is_file())
                && !hierarchy.contains(&path)
            {
                hierarchy.push(path);
            }
        }
        let mut stack = Vec::new();
        for path in hierarchy.iter().rev() {
            config.load(path, &mut stack)?;
        }
        Ok(config)
    }

    fn load(&mut self, path: &Path, stack: &mut Vec<PathBuf>) -> Result<(), CrabinaryError> {
        let identity = fs::canonicalize(path)
            .map_err(|err| CrabinaryError::io_path("resolve Cargo config", path, err))?;
        if stack.contains(&identity) || stack.len() >= 64 {
            return Err(invalid("cyclic or excessive Cargo configuration includes"));
        }
        stack.push(identity);
        let text = fs::read_to_string(path)
            .map_err(|err| CrabinaryError::io_path("read Cargo config", path, err))?;
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(&text, TomlLimits::CARGO, &mut arena)?;
        let dir = path
            .parent()
            .ok_or_else(|| invalid("missing config directory"))?;
        if let Some(includes) = doc.root().get("include") {
            if !includes.is_array() {
                return Err(invalid("expected an array of Cargo config includes"));
            }
            for entry in includes.children() {
                if let Some(child) = included_config(dir, entry)? {
                    self.load(&child, stack)?;
                }
            }
        }
        let base = dir.parent().unwrap_or(dir);
        if let Some(target) = doc.get_str(&["build", "target-dir"], &mut String::new())? {
            self.target_dir = base.join(target);
        }
        self.sources.read(&doc, base)?;
        self.files.push(super::layout_path(path)?);
        stack.pop();
        Ok(())
    }
}

fn included_config(dir: &Path, entry: TomlNode<'_>) -> Result<Option<PathBuf>, CrabinaryError> {
    let (name, optional) = if entry.is_table() {
        let name = entry
            .get("path")
            .ok_or_else(|| invalid("missing config include path"))?;
        let optional = entry
            .get("optional")
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| invalid("expected boolean optional flag"))
            })
            .transpose()?;
        (name, optional.unwrap_or(false))
    } else {
        (entry, false)
    };
    let path = dir.join(name.as_str(&mut String::new())?);
    if path.extension().is_none_or(|ext| ext != "toml") {
        return Err(invalid("config includes must have a TOML extension"));
    }
    if optional && matches!(path.try_exists(), Ok(false)) {
        return Ok(None);
    }
    Ok(Some(path))
}

fn workspace_directory(invocation: &Path) -> Result<PathBuf, CrabinaryError> {
    if !invocation.join("Cargo.toml").is_file() {
        return Ok(invocation.to_owned());
    }
    let mut arena = TomlArena::new();
    for dir in invocation.ancestors() {
        let path = dir.join("Cargo.toml");
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| CrabinaryError::io_path("read Cargo manifest", &path, err))?;
        let doc = TomlDoc::parse_into(&text, TomlLimits::CARGO, &mut arena)?;
        if let Some(workspace) = doc.root().get("workspace") {
            let excluded = excluded_from_workspace(invocation, dir, workspace)?;
            return Ok(if excluded { invocation } else { dir }.to_owned());
        }
        if dir == invocation
            && let Some(root) = doc.get_str(&["package", "workspace"], &mut String::new())?
        {
            let root = dir.join(root);
            return fs::canonicalize(&root)
                .map_err(|err| CrabinaryError::io_path("resolve package workspace", &root, err));
        }
    }
    Ok(invocation.to_owned())
}

fn excluded_from_workspace(
    invocation: &Path,
    dir: &Path,
    workspace: TomlNode<'_>,
) -> Result<bool, CrabinaryError> {
    let Some(exclude) = workspace.get("exclude") else {
        return Ok(false);
    };
    let mut scratch = String::new();
    for entry in exclude.children() {
        if invocation.starts_with(dir.join(entry.as_str(&mut scratch)?)) {
            return Ok(true);
        }
    }
    Ok(false)
}
