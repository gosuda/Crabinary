//! The approved inventory of the disposable copy, and the copy itself.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::repo;
use crate::failure::Failure;

/// The S0 owner paths under which the replacement candidate adds files.
const NEW_PATHS: [&str; 6] = [
    "crates/", "vendor/", "docs/", "scripts/", ".cargo/", ".github/",
];
/// The files that every row needs.
const REQUIRED: [&str; 8] = [
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/config.toml",
    "rust-toolchain.toml",
    "scripts/check",
    "CONSTRAINTS.md",
    "SPEC.md",
    "crates/gate/stage",
];
const SECRET_NAMES: [&str; 7] = [
    ".netrc",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ecdsa_sk",
    "id_ed25519",
    "id_ed25519_sk",
];

/// The paths of the copy, and whether the clearance has not yet happened.
pub(super) struct Inventory {
    pub(super) paths: BTreeSet<String>,
    pub(super) before_clearance: bool,
}

pub(super) fn load(root: &Path) -> Result<Inventory, Failure> {
    let mut paths = repo::list(root, &["ls-files", "-z", "--cached"])?;
    let delete = deletions(root)?;
    let before_clearance = !delete.is_empty() && delete.is_subset(&paths);
    if before_clearance {
        paths.retain(|path| !delete.contains(path));
        add_new(root, &mut paths)?;
    }
    paths.retain(|path| !secret(path));
    Ok(Inventory {
        paths,
        before_clearance,
    })
}

fn add_new(root: &Path, paths: &mut BTreeSet<String>) -> Result<(), Failure> {
    let others = repo::list(root, &["ls-files", "-z", "--others", "--exclude-standard"])?;
    let new = others
        .into_iter()
        .filter(|path| NEW_PATHS.iter().any(|prefix| path.starts_with(prefix)));
    paths.extend(new);
    Ok(())
}

/// The paths that the approved clearance list labels `delete`.
fn deletions(root: &Path) -> Result<BTreeSet<String>, Failure> {
    let path = root.join("docs/clearance-list.md");
    let text = std::fs::read_to_string(&path).map_err(|error| Failure::at(&path, error))?;
    let rows = text.lines().filter_map(|line| {
        line.strip_prefix("| `")?
            .strip_suffix("` | delete |")
            .map(str::to_string)
    });
    Ok(rows.collect())
}

fn secret(path: &str) -> bool {
    let mut parts = path.split('/').rev();
    let name = parts.next().unwrap_or_default();
    parts.any(|part| part == ".git") || secret_name(name)
}

fn secret_name(name: &str) -> bool {
    let extension = Path::new(name).extension();
    name == ".env"
        || name.starts_with(".env.")
        || extension.is_some_and(|e| e == "pem" || e == "key")
        || SECRET_NAMES.contains(&name)
}

/// Stops when a required input is in no list.
pub(super) fn require<'a>(
    inventory: &Inventory,
    targets: impl Iterator<Item = &'a str>,
) -> Result<(), Failure> {
    let missing = REQUIRED
        .into_iter()
        .chain(targets)
        .find(|path| !inventory.paths.contains(*path));
    match missing {
        Some(path) => Err(Failure::tool(format!(
            "{path}: required input is in no list"
        ))),
        None => Ok(()),
    }
}

/// Copies the inventory and returns the paths that exist in the working tree.
pub(super) fn copy(
    root: &Path,
    target: &Path,
    inventory: &Inventory,
) -> Result<BTreeSet<String>, Failure> {
    let mut copied = BTreeSet::new();
    for path in &inventory.paths {
        if copy_one(root, target, Path::new(path))? {
            copied.insert(path.clone());
        }
    }
    Ok(copied)
}

fn copy_one(root: &Path, target: &Path, path: &Path) -> Result<bool, Failure> {
    refuse_linked_parent(root, path)?;
    let from = root.join(path);
    let meta = match std::fs::symlink_metadata(&from) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Failure::at(&from, error)),
    };
    if meta.is_dir() {
        return Ok(false);
    }
    let to = target.join(path);
    create_parent(&to)?;
    let copied = if meta.is_symlink() {
        copy_link(&from, &to)
    } else {
        std::fs::copy(&from, &to).map(drop)
    };
    copied.map_err(|error| Failure::at(&from, error))?;
    Ok(true)
}

fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    let original = std::fs::read_link(from)?;
    platform::fs::symlink(&original, to)
}

pub(super) fn create_parent(path: &Path) -> Result<(), Failure> {
    let parent = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    std::fs::create_dir_all(&parent).map_err(|error| Failure::at(&parent, error))
}

fn refuse_linked_parent(root: &Path, path: &Path) -> Result<(), Failure> {
    let linked = path
        .ancestors()
        .skip(1)
        .filter(|parent| !parent.as_os_str().is_empty())
        .any(|parent| root.join(parent).is_symlink());
    if linked {
        return Err(Failure::tool(format!(
            "{}: a parent directory is a symbolic link",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::path::PathBuf;

    #[cfg(unix)]
    use super::{Inventory, copy};
    #[cfg(unix)]
    use crate::fixture::Scratch;

    #[cfg(unix)]
    #[test]
    fn copied_inventory_preserves_relative_symbolic_links() {
        check_copied_inventory_preserves_relative_symbolic_links();
    }

    #[cfg(unix)]
    fn check_copied_inventory_preserves_relative_symbolic_links() {
        let source = Scratch::new();
        let target = Scratch::new();
        source.write("target", "before");
        platform::fs::symlink(std::path::Path::new("target"), &source.path().join("link")).unwrap();
        assert!(source.path().join("link").is_symlink());
        let inventory = Inventory {
            paths: ["link", "target"].map(str::to_owned).into(),
            before_clearance: false,
        };

        copy(source.path(), target.path(), &inventory).unwrap();

        let copied = target.path().join("link");
        let link_target = std::fs::read_link(&copied).unwrap();
        std::fs::write(target.path().join("target"), b"after").unwrap();
        assert!(copied.is_symlink());
        assert_eq!(link_target, PathBuf::from("target"));
        assert_eq!(std::fs::read(&copied).unwrap(), b"after");
    }
}
