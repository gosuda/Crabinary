//! Strict sans-IO `Cargo.lock` v1 through v4 parser backed by `TomlDoc`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::error::CrabinaryError;
use crate::plan::toml::{TomlArena, TomlDoc, TomlLimits, TomlNode, TomlValueKind};

/// Resolved dependency selector inside a [`LockPackage`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LockDep {
    /// Target package name.
    pub name: String,
    /// Optional version selector when multiple versions of `name` exist.
    pub version: Option<String>,
    /// Optional source selector when multiple sources of `name` exist.
    pub source: Option<String>,
    /// Resolved index into [`Lockfile::packages`].
    pub package_index: usize,
}

/// One `[[package]]` entry parsed from `Cargo.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockPackage {
    /// Package name.
    pub name: String,
    /// Normalized semantic version string.
    pub version: String,
    /// Source origin (`registry+...`, `sparse+...`, `git+...`), or `None` for path/workspace packages.
    pub source: Option<String>,
    /// Optional SHA-256 hex digest for registry packages.
    pub checksum: Option<String>,
    /// Resolved dependency edges in manifest lockfile order.
    pub dependencies: Vec<LockDep>,
}

/// Parsed and dependency-validated `Cargo.lock` across formats v1 through v4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lockfile {
    /// Detected Cargo lockfile format version (`1..=4`).
    pub format_version: u32,
    /// Packages in lockfile order.
    pub packages: Vec<LockPackage>,
}

impl Lockfile {
    /// Parses `Cargo.lock` text with strict format v1-v4 validation.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Lockfile`] on malformed TOML, invalid fields, duplicate identities, or dangling dependencies.
    pub fn parse(src: &str) -> Result<Self, CrabinaryError> {
        Self::parse_for_path(Path::new("Cargo.lock"), src)
    }

    /// Parses `Cargo.lock` text annotated with `path` for error diagnostics.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Lockfile`] on malformed TOML, invalid fields, duplicate identities, or dangling dependencies.
    pub fn parse_for_path(path: &Path, src: &str) -> Result<Self, CrabinaryError> {
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(src, TomlLimits::CARGO, &mut arena)
            .map_err(|err| lock_err(path, format!("invalid TOML: {err}")))?;
        let root = doc.root();
        let explicit_version = parse_lock_version(path, root)?;

        let mut packages = Vec::new();
        let mut seen_identities = HashSet::new();
        let mut scratch = String::new();
        let mut raw_deps: Vec<Vec<String>> = Vec::new();

        let legacy_root = root.get("root");
        if let Some(entry) = legacy_root {
            if explicit_version.is_some_and(|version| version != 1) {
                return Err(lock_err(path, "`[root]` requires lockfile v1".to_owned()));
            }
            let (pkg, deps) = parse_package_entry(path, entry, &mut scratch)?;
            seen_identities.insert((pkg.name.clone(), pkg.version.clone(), pkg.source.clone()));
            packages.push(pkg);
            raw_deps.push(deps);
        }
        if let Some(pkg_array) = root.get("package") {
            if pkg_array.kind() != TomlValueKind::Array {
                return Err(lock_err(
                    path,
                    "`package` must be an array of tables".to_owned(),
                ));
            }
            for entry in pkg_array.children() {
                let (pkg, deps) = parse_package_entry(path, entry, &mut scratch)?;
                let identity = (pkg.name.clone(), pkg.version.clone(), pkg.source.clone());
                if !seen_identities.insert(identity) {
                    return Err(lock_err(
                        path,
                        format!(
                            "duplicate package entry `{}` version `{}`",
                            pkg.name, pkg.version
                        ),
                    ));
                }
                packages.push(pkg);
                raw_deps.push(deps);
            }
        }

        let has_metadata_checksums =
            apply_metadata_checksums(path, root, explicit_version, &mut packages, &mut scratch)?;
        let format_version = resolve_format_version(
            explicit_version,
            has_metadata_checksums || legacy_root.is_some(),
        );
        resolve_all_deps(path, &mut packages, &raw_deps)?;

        Ok(Self {
            format_version,
            packages,
        })
    }

    /// Finds the unique package index matching `name` and optional `version` / `source` selectors.
    #[must_use]
    pub fn find_package(
        &self,
        name: &str,
        version: Option<&str>,
        source: Option<&str>,
    ) -> Option<usize> {
        match select_package(&self.packages, name, version, source) {
            SelectorMatch::One(idx) => Some(idx),
            SelectorMatch::None | SelectorMatch::Ambiguous => None,
        }
    }
}

fn parse_lock_version(path: &Path, root: TomlNode<'_>) -> Result<Option<u32>, CrabinaryError> {
    let Some(ver_node) = root.get("version") else {
        return Ok(None);
    };
    let Some(raw) = ver_node.as_i64() else {
        return Err(lock_err(
            path,
            "lockfile `version` must be an integer 1..=4".to_owned(),
        ));
    };
    match u32::try_from(raw) {
        Ok(v @ 1..=4) => Ok(Some(v)),
        _ => Err(lock_err(
            path,
            format!("unsupported Cargo.lock version {raw}; expected 1..=4"),
        )),
    }
}

fn resolve_format_version(explicit: Option<u32>, has_metadata_checksums: bool) -> u32 {
    if let Some(v) = explicit {
        v
    } else if has_metadata_checksums {
        1
    } else {
        2
    }
}

fn parse_package_entry(
    path: &Path,
    entry: TomlNode<'_>,
    scratch: &mut String,
) -> Result<(LockPackage, Vec<String>), CrabinaryError> {
    if !entry.is_table() {
        return Err(lock_err(
            path,
            "each `[[package]]` entry must be a table".to_owned(),
        ));
    }
    let name = require_str(path, entry, "name", scratch)?;
    if !is_valid_package_name(&name) {
        return Err(lock_err(path, format!("invalid package name `{name}`")));
    }
    let version = require_str(path, entry, "version", scratch)?;
    if !is_valid_semver(&version) {
        return Err(lock_err(
            path,
            format!("package `{name}` has invalid semver `{version}`"),
        ));
    }
    let source = optional_str(path, entry, "source", scratch)?;
    if let Some(src_val) = source.as_deref() {
        validate_lock_source(path, &name, src_val)?;
    }
    let checksum = optional_str(path, entry, "checksum", scratch)?;
    if let Some(sum) = checksum.as_deref() {
        validate_checksum(path, &name, source.as_deref(), sum)?;
    }
    let deps = parse_dep_list(path, &name, entry, scratch)?;
    Ok((
        LockPackage {
            name,
            version,
            source,
            checksum,
            dependencies: Vec::new(),
        },
        deps,
    ))
}

fn require_str(
    path: &Path,
    table: TomlNode<'_>,
    key: &str,
    scratch: &mut String,
) -> Result<String, CrabinaryError> {
    let Some(node) = table.get(key) else {
        return Err(lock_err(path, format!("missing `{key}` in `[[package]]`")));
    };
    let val = node
        .as_str(scratch)
        .map_err(|err| lock_err(path, format!("`{key}` must be a string: {err}")))?;
    Ok(val.to_owned())
}

fn optional_str(
    path: &Path,
    table: TomlNode<'_>,
    key: &str,
    scratch: &mut String,
) -> Result<Option<String>, CrabinaryError> {
    let Some(node) = table.get(key) else {
        return Ok(None);
    };
    let val = node
        .as_str(scratch)
        .map_err(|err| lock_err(path, format!("`{key}` must be a string: {err}")))?;
    if val.is_empty() {
        return Err(lock_err(path, format!("`{key}` must not be empty")));
    }
    Ok(Some(val.to_owned()))
}

fn parse_dep_list(
    path: &Path,
    pkg_name: &str,
    table: TomlNode<'_>,
    scratch: &mut String,
) -> Result<Vec<String>, CrabinaryError> {
    let Some(list) = table.get("dependencies") else {
        return Ok(Vec::new());
    };
    if !list.is_array() {
        return Err(lock_err(
            path,
            format!("package `{pkg_name}` `dependencies` must be an array"),
        ));
    }
    let mut deps = Vec::with_capacity(list.len());
    for item in list.children() {
        let dep = item.as_str(scratch).map_err(|err| {
            lock_err(
                path,
                format!("package `{pkg_name}` dependency must be a string: {err}"),
            )
        })?;
        deps.push(dep.to_owned());
    }
    Ok(deps)
}

fn apply_metadata_checksums(
    path: &Path,
    root: TomlNode<'_>,
    explicit_version: Option<u32>,
    packages: &mut [LockPackage],
    scratch: &mut String,
) -> Result<bool, CrabinaryError> {
    let Some(meta) = root.get("metadata") else {
        return Ok(false);
    };
    if !meta.is_table() {
        return Err(lock_err(path, "`[metadata]` must be a table".to_owned()));
    }
    let mut found_any = false;
    for entry in meta.children() {
        let Some(selector) = entry.key().strip_prefix("checksum ") else {
            continue;
        };
        if matches!(explicit_version, Some(v) if v >= 3) {
            return Err(lock_err(
                path,
                format!("`[metadata]` checksum `{selector}` is invalid in lockfile v3+"),
            ));
        }
        found_any = true;
        let sum = entry.as_str(scratch).map_err(|err| {
            lock_err(
                path,
                format!("`[metadata]` checksum for `{selector}` must be a string: {err}"),
            )
        })?;
        if sum == "<none>" {
            continue;
        }
        let Some((name, ver, src)) = split_selector(selector) else {
            return Err(lock_err(
                path,
                format!("invalid `[metadata]` checksum selector `{selector}`"),
            ));
        };
        let SelectorMatch::One(idx) = select_package(packages, name, ver, src) else {
            return Err(lock_err(
                path,
                format!("`[metadata]` checksum `{selector}` does not uniquely match a package"),
            ));
        };
        let pkg = &mut packages[idx];
        if pkg.checksum.is_some() {
            return Err(lock_err(
                path,
                format!(
                    "`[metadata]` checksum overrides inline checksum for `{}`",
                    pkg.name
                ),
            ));
        }
        validate_checksum(path, &pkg.name, pkg.source.as_deref(), sum)?;
        pkg.checksum = Some(sum.to_owned());
    }
    Ok(found_any)
}

fn resolve_all_deps(
    path: &Path,
    packages: &mut [LockPackage],
    raw_deps: &[Vec<String>],
) -> Result<(), CrabinaryError> {
    for (idx, selectors) in raw_deps.iter().enumerate() {
        let owner_name = &packages[idx].name;
        let mut resolved = Vec::with_capacity(selectors.len());
        for sel in selectors {
            let Some((name, version, source)) = split_selector(sel) else {
                return Err(lock_err(
                    path,
                    format!("package `{owner_name}` has malformed dependency selector `{sel}`"),
                ));
            };
            let target_idx = match select_package(packages, name, version, source) {
                SelectorMatch::One(i) => i,
                SelectorMatch::None => {
                    return Err(lock_err(
                        path,
                        format!("package `{owner_name}` depends on missing `{sel}`"),
                    ));
                }
                SelectorMatch::Ambiguous => {
                    return Err(lock_err(
                        path,
                        format!("package `{owner_name}` dependency `{sel}` is ambiguous"),
                    ));
                }
            };
            resolved.push(LockDep {
                name: name.to_owned(),
                version: version.map(str::to_owned),
                source: source.map(str::to_owned),
                package_index: target_idx,
            });
        }
        packages[idx].dependencies = resolved;
    }
    Ok(())
}

enum SelectorMatch {
    None,
    One(usize),
    Ambiguous,
}

fn select_package(
    packages: &[LockPackage],
    name: &str,
    version: Option<&str>,
    source: Option<&str>,
) -> SelectorMatch {
    let mut matched: Option<usize> = None;
    for (idx, pkg) in packages.iter().enumerate() {
        if pkg.name != name {
            continue;
        }
        if let Some(ver) = version
            && pkg.version != ver
        {
            continue;
        }
        if let Some(src) = source
            && !source_matches(pkg.source.as_deref(), src)
        {
            continue;
        }
        if matched.is_some() {
            return SelectorMatch::Ambiguous;
        }
        matched = Some(idx);
    }
    matched.map_or(SelectorMatch::None, SelectorMatch::One)
}

fn source_matches(pkg_source: Option<&str>, selector_source: &str) -> bool {
    let Some(full) = pkg_source else {
        return false;
    };
    if full == selector_source {
        return true;
    }
    if full.starts_with("git+")
        && !selector_source.contains('#')
        && let Some((base, _)) = full.split_once('#')
    {
        return base == selector_source;
    }
    false
}

fn split_selector(selector: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    let mut parts = selector.splitn(3, ' ');
    let name = parts.next().filter(|s| !s.is_empty())?;
    let version = parts.next();
    if let Some(ver) = version
        && ver.is_empty()
    {
        return None;
    }
    let source = match parts.next() {
        None => None,
        Some(rest) => {
            let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
            if inner.is_empty() {
                return None;
            }
            Some(inner)
        }
    };
    Some((name, version, source))
}

fn validate_lock_source(path: &Path, name: &str, source: &str) -> Result<(), CrabinaryError> {
    if source.starts_with("registry+") || source.starts_with("sparse+") {
        if source.contains(char::is_whitespace) || source.contains(char::is_control) {
            return Err(lock_err(
                path,
                format!("package `{name}` has whitespace in registry source `{source}`"),
            ));
        }
        return Ok(());
    }
    if let Some(rest) = source.strip_prefix("git+") {
        let Some((url, commit)) = rest.split_once('#') else {
            return Err(lock_err(
                path,
                format!("package `{name}` git source `{source}` missing `#commit`"),
            ));
        };
        if url.is_empty() || !is_valid_git_commit(commit) {
            return Err(lock_err(
                path,
                format!("package `{name}` has invalid git source `{source}`"),
            ));
        }
        return Ok(());
    }
    Err(lock_err(
        path,
        format!("package `{name}` has unsupported source `{source}`"),
    ))
}

fn validate_checksum(
    path: &Path,
    name: &str,
    source: Option<&str>,
    sum: &str,
) -> Result<(), CrabinaryError> {
    let is_registry =
        source.is_some_and(|s| s.starts_with("registry+") || s.starts_with("sparse+"));
    if !is_registry {
        return Err(lock_err(
            path,
            format!("package `{name}` has checksum on non-registry source"),
        ));
    }
    if sum.len() != 64 || !sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(lock_err(
            path,
            format!("package `{name}` has invalid SHA-256 checksum `{sum}`"),
        ));
    }
    Ok(())
}

fn is_valid_git_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn is_valid_semver(version: &str) -> bool {
    let (base, build) = version
        .split_once('+')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    let (core, pre) = base
        .split_once('-')
        .map_or((base, None), |(core, pre)| (core, Some(pre)));
    for (part, numeric_rule) in [(pre, true), (build, false)] {
        if let Some(part) = part
            && part.split('.').any(|s| {
                s.is_empty()
                    || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    || (numeric_rule
                        && s.len() > 1
                        && s.starts_with('0')
                        && s.bytes().all(|b| b.is_ascii_digit()))
            })
        {
            return false;
        }
    }
    let mut nums = core.split('.');
    let valid_part = |part: Option<&str>| -> bool {
        let Some(p) = part else {
            return false;
        };
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        (p.len() == 1 || !p.starts_with('0')) && p.parse::<u64>().is_ok()
    };
    valid_part(nums.next())
        && valid_part(nums.next())
        && valid_part(nums.next())
        && nums.next().is_none()
}

fn lock_err(path: &Path, message: String) -> CrabinaryError {
    CrabinaryError::Lockfile {
        path: PathBuf::from(path),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_root_participates_in_dependency_validation() -> Result<(), CrabinaryError> {
        let lock = Lockfile::parse(
            "[root]\nname='app'\nversion='1.0.0'\ndependencies=['leaf 0.1.0']\n[[package]]\nname='leaf'\nversion='0.1.0'",
        )?;
        assert_eq!(lock.format_version, 1);
        assert_eq!(lock.packages[0].name, "app");
        assert_eq!(lock.packages[0].dependencies[0].package_index, 1);
        assert!(
            Lockfile::parse("[root]\nname='app'\nversion='1.0.0'\ndependencies=['missing']")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn parses_cargo_lock_v1_through_v4() -> Result<(), CrabinaryError> {
        let v1 = r#"
[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "rand 0.8.5 (registry+https://github.com/rust-lang/crates.io-index)",
]

[[package]]
name = "rand"
version = "0.8.5"
source = "registry+https://github.com/rust-lang/crates.io-index"

[metadata]
"checksum rand 0.8.5 (registry+https://github.com/rust-lang/crates.io-index)" = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
"#;
        let lock1 = Lockfile::parse(v1)?;
        assert_eq!(lock1.format_version, 1);
        assert_eq!(lock1.packages.len(), 2);
        assert_eq!(
            lock1.packages[1].checksum.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(lock1.packages[0].dependencies[0].package_index, 1);

        let v2 = r#"
[[package]]
name = "app"
version = "0.1.0"
dependencies = ["helper"]

[[package]]
name = "helper"
version = "0.2.0"
"#;
        let lock2 = Lockfile::parse(v2)?;
        assert_eq!(lock2.format_version, 2);
        assert_eq!(lock2.packages[0].dependencies[0].package_index, 1);

        let v3 = r#"
version = 3

[[package]]
name = "app"
version = "0.1.0"
dependencies = ["dep 1.0.0", "dep 2.0.0"]

[[package]]
name = "dep"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"

[[package]]
name = "dep"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
"#;
        let lock3 = Lockfile::parse(v3)?;
        assert_eq!(lock3.format_version, 3);
        assert_eq!(lock3.packages[0].dependencies[0].package_index, 1);
        assert_eq!(lock3.packages[0].dependencies[1].package_index, 2);

        let v4 = r#"
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "gitpkg 0.3.0 (git+https://example.com/repo.git?branch=feat%2Fone)",
]

[[package]]
name = "gitpkg"
version = "0.3.0"
source = "git+https://example.com/repo.git?branch=feat%2Fone#0123456789abcdef0123456789abcdef01234567"
"#;
        let lock4 = Lockfile::parse(v4)?;
        assert_eq!(lock4.format_version, 4);
        assert_eq!(lock4.packages[0].dependencies[0].package_index, 1);
        Ok(())
    }

    #[test]
    fn does_not_split_on_embedded_package_header_in_strings() -> Result<(), CrabinaryError> {
        let trick = r#"
version = 4

[metadata]
note = """
[[package]]
name = "fake"
version = "9.9.9"
"""

[[package]]
name = "real"
version = "1.0.0"
"#;
        let lock = Lockfile::parse(trick)?;
        assert_eq!(lock.packages.len(), 1);
        assert_eq!(lock.packages[0].name, "real");
        Ok(())
    }

    #[test]
    fn rejects_invalid_lockfiles() {
        let invalid = [
            "version = 5\n",
            "[[package]]\nname = \"a\"\nversion = \"not-semver\"\n",
            "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nchecksum = \"deadbeef\"\n",
            "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n",
            "version = 3\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\ndependencies = [\"missing\"]\n",
            "version = 3\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nsource = \"git+https://example.com/r#bad\"\n",
            "version = 3\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n[metadata]\n\"checksum a 1.0.0\" = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\n",
        ];
        for case in invalid {
            assert!(
                Lockfile::parse(case).is_err(),
                "expected error for:\n{case}"
            );
        }
        let ambiguous = r#"
version = 3
[[package]]
name = "a"
version = "1.0.0"
dependencies = ["b"]
[[package]]
name = "b"
version = "1.0.0"
[[package]]
name = "b"
version = "2.0.0"
"#;
        assert!(Lockfile::parse(ambiguous).is_err());
    }
}
