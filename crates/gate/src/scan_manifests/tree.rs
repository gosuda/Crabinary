//! The expected input set and the dependencies that a manifest declares.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::failure::{self, Failure};

/// Directories whose files the text and token rules read.
const SCANNED: [&str; 4] = ["crates", "scripts", ".cargo", ".github"];
const IGNORED: &str = "crates/gate/corpus";

pub(super) struct Manifest {
    /// Relative to the root.
    pub(super) path: PathBuf,
    pub(super) text: String,
    pub(super) table: Table,
}

impl Manifest {
    fn load(root: &Path, path: PathBuf) -> Result<Manifest, Failure> {
        let full = root.join(&path);
        let text = read_text(&full)?;
        let table = text
            .parse::<Table>()
            .map_err(|error| Failure::at(&full, error))?;
        Ok(Manifest { path, text, table })
    }

    /// The first line that holds `needle`, else line 1.
    pub(super) fn line_of(&self, needle: &str) -> u32 {
        let found = self.text.lines().position(|line| line.contains(needle));
        found.map_or(1, |index| u32::try_from(index + 1).unwrap_or(u32::MAX))
    }

    pub(super) fn package(&self, key: &str) -> Option<&Value> {
        self.table.get("package")?.get(key)
    }
}

pub(super) struct Member {
    /// Member directory as the root manifest lists it.
    pub(super) dir: String,
    pub(super) name: String,
    pub(super) manifest: Manifest,
    pub(super) dependencies: Vec<Dependency>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Section {
    Normal,
    Build,
    Dev,
}

pub(super) struct Dependency {
    pub(super) key: String,
    /// The package that the key names, after a rename.
    pub(super) package: String,
    pub(super) section: Section,
    pub(super) path: Option<String>,
}

pub(super) struct Tree {
    pub(super) root: PathBuf,
    pub(super) constraints: (PathBuf, String),
    pub(super) workspace: Manifest,
    pub(super) lock: Manifest,
    pub(super) config: Manifest,
    pub(super) members: Vec<Member>,
    pub(super) vendored: Vec<PathBuf>,
    /// Member entries of the root manifest that are patterns.
    pub(super) patterns: Vec<String>,
    /// Files below [`SCANNED`] and the root manifest, relative to the root.
    pub(super) files: Vec<PathBuf>,
}

impl Tree {
    pub(super) fn load(root: &Path) -> Result<Tree, Failure> {
        let constraints = PathBuf::from("CONSTRAINTS.md");
        let text = read_text(&root.join(&constraints))?;
        let workspace = Manifest::load(root, "Cargo.toml".into())?;
        let lock = Manifest::load(root, "Cargo.lock".into())?;
        let config = Manifest::load(root, ".cargo/config.toml".into())?;
        let (patterns, members) = members(root, &workspace)?;
        let (files, vendored) = inputs(root)?;
        Ok(Tree {
            root: root.to_path_buf(),
            constraints: (constraints, text),
            workspace,
            lock,
            config,
            members,
            vendored,
            patterns,
            files,
        })
    }

    pub(super) fn manifest(&self, path: &Path) -> Result<Manifest, Failure> {
        Manifest::load(&self.root, path.to_path_buf())
    }

    /// The member whose library or binary root is `path`.
    pub(super) fn crate_root_of(&self, path: &Path) -> Option<&Member> {
        self.members
            .iter()
            .find(|member| is_crate_root(member, path))
    }
}

fn is_crate_root(member: &Member, path: &Path) -> bool {
    let Ok(inner) = path.strip_prefix(&member.dir) else {
        return false;
    };
    inner == Path::new("src/lib.rs")
        || inner == Path::new("src/main.rs")
        || target_paths(&member.manifest.table).any(|target| inner == Path::new(target))
}

fn members(root: &Path, workspace: &Manifest) -> Result<(Vec<String>, Vec<Member>), Failure> {
    let (patterns, dirs): (Vec<_>, Vec<_>) = member_dirs(workspace)
        .into_iter()
        .partition(|dir| dir.contains(['*', '?', '[']));
    let members = dirs
        .into_iter()
        .map(|dir| member(root, dir, workspace))
        .collect::<Result<_, _>>()?;
    Ok((patterns, members))
}

fn inputs(root: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), Failure> {
    let mut files = vec![PathBuf::from("Cargo.toml")];
    for dir in SCANNED {
        walk(root, Path::new(dir), &mut files)?;
    }
    let mut vendored = Vec::new();
    walk(root, Path::new("vendor"), &mut vendored)?;
    vendored.retain(|path| path.ends_with("Cargo.toml"));
    Ok((files, vendored))
}

fn target_paths(table: &Table) -> impl Iterator<Item = &str> {
    let lib = table.get("lib").into_iter();
    let bins = table.get("bin").and_then(Value::as_array);
    lib.chain(bins.into_iter().flatten())
        .filter_map(|target| target.get("path")?.as_str())
}

fn read_text(path: &Path) -> Result<String, Failure> {
    String::from_utf8(failure::read(path)?).map_err(|error| Failure::at(path, error))
}

fn member_dirs(workspace: &Manifest) -> Vec<String> {
    let listed = workspace
        .table
        .get("workspace")
        .and_then(|table| table.get("members"))
        .and_then(Value::as_array);
    listed
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect()
}

fn member(root: &Path, dir: String, workspace: &Manifest) -> Result<Member, Failure> {
    let manifest = Manifest::load(root, Path::new(&dir).join("Cargo.toml"))?;
    let name = manifest.package("name").and_then(Value::as_str);
    let name = name.unwrap_or_default().to_owned();
    let mut dependencies = Vec::new();
    collect(&manifest.table, workspace, &mut dependencies);
    let targets = manifest.table.get("target").and_then(Value::as_table);
    for target in targets.into_iter().flat_map(Table::values) {
        if let Some(target) = target.as_table() {
            collect(target, workspace, &mut dependencies);
        }
    }
    Ok(Member {
        dir,
        name,
        manifest,
        dependencies,
    })
}

fn collect(table: &Table, workspace: &Manifest, out: &mut Vec<Dependency>) {
    let sections = [
        ("dependencies", Section::Normal),
        ("build-dependencies", Section::Build),
        ("build_dependencies", Section::Build),
        ("dev-dependencies", Section::Dev),
        ("dev_dependencies", Section::Dev),
    ];
    for (name, section) in sections {
        let entries = table.get(name).and_then(Value::as_table);
        for (key, value) in entries.into_iter().flatten() {
            out.push(dependency(key, value, section, workspace));
        }
    }
}

fn dependency(key: &str, value: &Value, section: Section, workspace: &Manifest) -> Dependency {
    let inherited = value.get("workspace").and_then(Value::as_bool) == Some(true);
    let shared = inherited
        .then(|| {
            let table = workspace.table.get("workspace")?;
            table.get("dependencies")?.get(key)
        })
        .flatten();
    let source = shared.unwrap_or(value);
    let text = |name: &str| source.get(name).and_then(Value::as_str);
    Dependency {
        key: key.to_owned(),
        package: text("package").unwrap_or(key).to_owned(),
        section,
        path: text("path").map(str::to_owned),
    }
}

/// Collects the files below `dir`. Secret files and the corpus stay unread;
/// a symbolic link to a directory is not followed.
fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Failure> {
    let full = root.join(dir);
    if dir == Path::new(IGNORED) || !full.is_dir() {
        return Ok(());
    }
    for name in listing(&full)? {
        visit(root, dir.join(&name), out)?;
    }
    Ok(())
}

fn listing(dir: &Path) -> Result<Vec<OsString>, Failure> {
    let entries = std::fs::read_dir(dir).map_err(|error| Failure::at(dir, error))?;
    let mut names = entries
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::at(dir, error))?;
    names.sort();
    Ok(names)
}

fn visit(root: &Path, path: PathBuf, out: &mut Vec<PathBuf>) -> Result<(), Failure> {
    let kind = std::fs::symlink_metadata(root.join(&path))
        .map_err(|error| Failure::at(&root.join(&path), error))?;
    if kind.is_dir() {
        walk(root, &path, out)?;
    } else if root.join(&path).is_file()
        && !path
            .file_name()
            .is_some_and(|name| secret(&name.to_string_lossy()))
    {
        out.push(path);
    }
    Ok(())
}

fn secret(name: &str) -> bool {
    let extension = Path::new(name).extension();
    name.starts_with(".env") || extension.is_some_and(|e| e == "pem" || e == "key")
}
