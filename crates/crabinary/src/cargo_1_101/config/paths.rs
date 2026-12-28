//! Lexical path normalization matching Cargo's config-include resolution.

use std::path::{Component, Path, PathBuf};

pub(super) fn normalize(path: &Path) -> PathBuf {
    let mut components = path.components().peekable();
    let mut normalized = match components.peek().copied() {
        Some(prefix @ Component::Prefix(_)) => {
            components.next();
            PathBuf::from(prefix.as_os_str())
        }
        _ => PathBuf::new(),
    };
    for component in components {
        match component {
            Component::Prefix(_) => unreachable!(),
            Component::RootDir => normalized.push(Component::RootDir),
            Component::CurDir => {}
            Component::ParentDir => parent(&mut normalized),
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn parent(normalized: &mut PathBuf) {
    if normalized.ends_with(Component::ParentDir) {
        normalized.push(Component::ParentDir);
        return;
    }
    if !normalized.pop() && !normalized.has_root() {
        normalized.push(Component::ParentDir);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::normalize;

    #[test]
    fn parent_components_are_removed_lexically() {
        check_parent_components_are_removed_lexically();
    }

    fn check_parent_components_are_removed_lexically() {
        assert_eq!(
            normalize(Path::new("base/link/../included.toml")),
            Path::new("base/included.toml")
        );
    }

    #[test]
    fn parent_components_do_not_escape_a_root() {
        check_parent_components_do_not_escape_a_root();
    }

    fn check_parent_components_do_not_escape_a_root() {
        assert_eq!(
            normalize(Path::new("/../included.toml")),
            Path::new("/included.toml")
        );
    }

    #[test]
    fn relative_parent_components_are_preserved() {
        check_relative_parent_components_are_preserved();
    }

    fn check_relative_parent_components_are_preserved() {
        assert_eq!(
            normalize(Path::new("../included.toml")),
            Path::new("../included.toml")
        );
    }
}
