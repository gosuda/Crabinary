use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crabinary_engine::error::CrabinaryError;
use rustc_data_structures::stable_hash::StableHasher;

use crabinary_engine::plan::TomlDoc;

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const SPARSE_IO: &str = "sparse+https://index.crates.io/";

pub(super) fn invalid(detail: &str) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "Cargo source",
        detail: detail.to_owned(),
    }
}

#[derive(Default)]
struct Source {
    registry: Option<String>,
    replacement: Option<String>,
    directory: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct Sources(BTreeMap<String, Source>);

pub(super) enum Location<'a> {
    Directory(&'a Path),
    Registry(&'a str),
}

impl Sources {
    pub(super) fn read(&mut self, doc: &TomlDoc<'_>, base: &Path) -> Result<(), CrabinaryError> {
        let Some(table) = doc.root().get("source") else {
            return Ok(());
        };
        if !table.is_table() {
            return Err(invalid("source must be a table"));
        }
        let mut scratch = String::new();
        for entry in table.children() {
            if !entry.is_table() {
                return Err(invalid("source entry must be a table"));
            }
            let source = self.0.entry(entry.key().to_owned()).or_default();
            if let Some(value) = entry.get("replace-with") {
                source.replacement = Some(value.as_str(&mut scratch)?.to_owned());
            }
            if let Some(value) = entry.get("registry") {
                let url = value.as_str(&mut scratch)?;
                source.registry = Some(if url.starts_with("sparse+") {
                    url.to_owned()
                } else {
                    format!("registry+{url}")
                });
            }
            if let Some(value) = entry.get("directory") {
                source.directory = Some(base.join(value.as_str(&mut scratch)?));
            }
            if source.directory.is_some() && source.registry.is_some() {
                return Err(invalid("ambiguous registry origin"));
            }
        }
        Ok(())
    }

    pub(super) fn vendor_dir(&self) -> Option<&Path> {
        let mut dirs = self
            .0
            .values()
            .filter_map(|source| source.directory.as_deref());
        let first = dirs.next()?;
        (dirs.next().is_none() && first.is_dir()).then_some(first)
    }

    pub(super) fn location<'a>(&'a self, locked: &'a str) -> Result<Location<'a>, CrabinaryError> {
        let mut matches = self.0.iter().filter(|(name, source)| {
            source.registry.as_deref() == Some(locked)
                || (name.as_str() == "crates-io" && matches!(locked, CRATES_IO | SPARSE_IO))
        });
        let Some((_, mut source)) = matches.next() else {
            return Ok(Location::Registry(locked));
        };
        if matches.next().is_some() {
            return Err(invalid("ambiguous source for locked registry"));
        }
        for _ in 0..=self.0.len() {
            let Some(next) = &source.replacement else {
                if let Some(dir) = source.directory.as_deref() {
                    return Ok(Location::Directory(dir));
                }
                return Ok(Location::Registry(
                    source.registry.as_deref().unwrap_or(locked),
                ));
            };
            source = self
                .0
                .get(next)
                .ok_or_else(|| invalid("unknown source replacement"))?;
            if source.directory.is_none()
                && source.registry.is_none()
                && source.replacement.is_none()
            {
                return Err(invalid("unsupported source replacement"));
            }
        }
        Err(invalid("cyclic source replacement"))
    }
}

/// Cargo 1.100 hashes its source-kind discriminant and canonical index URL, not just the host.
pub(super) fn registry_dirs(source: &str) -> impl Iterator<Item = String> {
    let sources = if source == CRATES_IO {
        [Some(SPARSE_IO), Some(CRATES_IO)]
    } else {
        [Some(source), None]
    };
    sources.into_iter().flatten().filter_map(|source| {
        let (tag, url) = if let Some(url) = source.strip_prefix("registry+") {
            (2_isize, url)
        } else if source.starts_with("sparse+") {
            (3_isize, source)
        } else {
            return None;
        };
        let (_, address) = url.split_once("://")?;
        let (authority, path) = address.split_once('/').unwrap_or((address, ""));
        let host = authority.split(':').next()?;
        if host.is_empty()
            || matches!(host, "." | "..")
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return None;
        }
        let mut hash = StableHasher::new();
        tag.hash(&mut hash);
        if path.is_empty() && !url.ends_with('/') {
            format!("{url}/").hash(&mut hash);
        } else if path.is_empty() {
            url.hash(&mut hash);
        } else {
            url.trim_end_matches('/').hash(&mut hash);
        }
        Some(format!(
            "{host}-{:016x}",
            Hasher::finish(&hash).swap_bytes()
        ))
    })
}
