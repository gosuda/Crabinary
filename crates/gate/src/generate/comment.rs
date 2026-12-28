//! The `.comment` object check of the gate class `receipt_accounting`: a
//! `ProductCode` object names no `rustc version`, a `ReferenceCode` object
//! names one (S1 task 17).

use platform::object::{ElfComments, elf_comments};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::failure::Failure;

#[cfg(test)]
mod tests;

const PREFIX: &str = "rustc version";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Comment {
    Product,
    Reference,
}

fn is_object(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "o")
}

fn fold(lane: Option<Comment>, seen: Comment, path: &Path) -> Result<Option<Comment>, Failure> {
    match lane {
        None => Ok(Some(seen)),
        Some(previous) if previous == seen => Ok(lane),
        _ => Err(Failure::finding(format!(
            "{}: mixed .comment evidence",
            path.display()
        ))),
    }
}

fn producer(strings: &[String]) -> Comment {
    if strings.iter().any(|text| text.starts_with(PREFIX)) {
        Comment::Reference
    } else {
        Comment::Product
    }
}

fn object_lane(path: &Path) -> Result<Comment, Failure> {
    let archive = path.extension().is_some_and(|ext| ext == "rlib");
    let evidence = elf_comments(path).map_err(|error| Failure::at(path, error))?;
    match evidence {
        ElfComments::Object(strings) if !archive => Ok(producer(&strings)),
        ElfComments::Archive(members) if archive => members
            .iter()
            .filter(|(name, _)| is_object(name))
            .try_fold(None, |lane, (_, strings)| {
                fold(lane, producer(strings), path)
            })?
            .ok_or_else(|| Failure::at(path, "rlib archive holds no object member")),
        ElfComments::Object(_) => Err(Failure::at(path, "rlib archive holds no object member")),
        ElfComments::Archive(_) => {
            Err(Failure::at(path, "plain object dump names archive members"))
        }
    }
}

fn files(out: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(out).map_err(|error| Failure::at(out, error))? {
        let path = entry.map_err(|error| Failure::at(out, error))?.path();
        if path
            .extension()
            .is_some_and(|ext| ext == "o" || ext == "rlib")
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// The lane that the objects of a forced launch name in `.comment`. Each
/// loose object and each `.o` member of an `rlib` archive is one checked
/// object; wrapper members are not checked, and an `rlib` without an `.o`
/// member is denied. A valid object without a `.comment` section counts as
/// unmarked. Conflicting observations are denied.
pub(crate) fn comment(out: &Path) -> Result<Comment, Failure> {
    let found = files(out)?;
    let mut lane = None;
    for path in &found {
        lane = fold(lane, object_lane(path)?, path)?;
    }
    match lane {
        Some(lane) => Ok(lane),
        None => Err(Failure::tool(format!(
            "{}: no checked object of the forced launch",
            out.display()
        ))),
    }
}
