//! The `.comment` object check of the gate class `receipt_accounting`: a
//! `ProductCode` object names no `rustc version`, a `ReferenceCode` object
//! names one (S1 task 17).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::failure::Failure;

const PREFIX: &str = "rustc version";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Comment {
    Product,
    Reference,
}

/// The strings of the `.comment` section of `object`.
fn strings(object: &Path) -> Result<Vec<String>, Failure> {
    platform::object::elf_comment_strings(object).map_err(|error| Failure::at(object, error))
}

fn objects(out: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(out)
        .map_err(|error| Failure::at(out, error))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::at(out, error))?
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "o"))
        .collect();
    found.sort();
    Ok(found)
}

/// The lane that the objects of a forced launch name in `.comment`. A forced
/// launch that leaves no object is a tool error.
pub(super) fn comment(out: &Path) -> Result<Comment, Failure> {
    let found = objects(out)?;
    if found.is_empty() {
        return Err(Failure::tool(format!(
            "{}: no object of the forced launch",
            out.display()
        )));
    }
    let reference = found
        .iter()
        .map(PathBuf::as_path)
        .map(strings)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .any(|text| text.starts_with(PREFIX));
    Ok(if reference {
        Comment::Reference
    } else {
        Comment::Product
    })
}
