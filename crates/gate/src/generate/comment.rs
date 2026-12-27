//! The `.comment` object check of the gate class `receipt_accounting`: a
//! `ProductCode` object names no `rustc version`, a `ReferenceCode` object
//! names one (S1 task 17).

use std::path::{Path, PathBuf};
use std::process::Command;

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

fn dump(object: &Path) -> Result<String, Failure> {
    let output = Command::new("readelf")
        .env("LC_ALL", "C")
        .args(["-p", ".comment"])
        .arg(object)
        .output()
        .map_err(|error| Failure::at(object, error))?;
    if !output.status.success() {
        return Err(Failure::at(object, output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn is_object(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "o")
}

fn marked(line: &str) -> bool {
    line.split_once(']')
        .is_some_and(|(_, text)| text.trim().starts_with(PREFIX))
}

fn member(header: &str, archive: &Path) -> Result<Option<Comment>, Failure> {
    let path = archive.to_string_lossy();
    let name = header
        .strip_prefix(path.as_ref())
        .and_then(|rest| rest.strip_prefix('('))
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or_else(|| Failure::at(archive, "malformed archive member header"))?;
    Ok(is_object(name).then_some(Comment::Product))
}

fn fold(
    lane: Option<Comment>,
    seen: Option<Comment>,
    path: &Path,
) -> Result<Option<Comment>, Failure> {
    match (lane, seen) {
        (_, None) => Ok(lane),
        (None, Some(seen)) => Ok(Some(seen)),
        (Some(lane), Some(seen)) if lane == seen => Ok(Some(lane)),
        _ => Err(Failure::finding(format!(
            "{}: mixed .comment evidence",
            path.display()
        ))),
    }
}

fn archive_lane(path: &Path) -> Result<Comment, Failure> {
    let dumped = dump(path)?;
    let mut lane = None;
    let mut current = None;
    for line in dumped.lines() {
        if let Some(header) = line.strip_prefix("File: ") {
            lane = fold(lane, current.take(), path)?;
            current = member(header, path)?;
        } else if current == Some(Comment::Product) && marked(line) {
            current = Some(Comment::Reference);
        }
    }
    fold(lane, current, path)?
        .ok_or_else(|| Failure::at(path, "rlib archive holds no object member"))
}

fn plain_lane(path: &Path) -> Result<Comment, Failure> {
    let dumped = dump(path)?;
    if dumped.lines().any(|line| line.starts_with("File: ")) {
        return Err(Failure::tool(format!(
            "{}: plain object dump names archive members",
            path.display()
        )));
    }
    Ok(if dumped.lines().any(marked) {
        Comment::Reference
    } else {
        Comment::Product
    })
}

fn object_lane(path: &Path) -> Result<Comment, Failure> {
    if path.extension().is_some_and(|ext| ext == "rlib") {
        archive_lane(path)
    } else {
        plain_lane(path)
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
        lane = fold(lane, Some(object_lane(path)?), path)?;
    }
    match lane {
        Some(lane) => Ok(lane),
        None => Err(Failure::tool(format!(
            "{}: no checked object of the forced launch",
            out.display()
        ))),
    }
}
