//! The `.comment` object check of the gate class `receipt_accounting`: a
//! `ProductCode` object names no `rustc version`, a `ReferenceCode` object
//! names one (S1 task 17).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::failure::Failure;

const PREFIX: &str = "rustc version";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Comment {
    Product,
    Reference,
}

fn dump(object: &Path) -> Result<String, Failure> {
    let output = Command::new("readelf")
        .args(["-p", ".comment"])
        .arg(object)
        .output()
        .map_err(|error| Failure::at(object, error))?;
    if !output.status.success() {
        return Err(Failure::at(object, output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn string(line: &str) -> Option<String> {
    let text = line.split_once(']')?.1.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

fn is_object(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "o")
}

fn archive(dumped: &str) -> (usize, Vec<String>) {
    let mut checked = 0;
    let mut object = false;
    let mut found = Vec::new();
    for line in dumped.lines() {
        if let Some(header) = line.strip_prefix("File: ") {
            let header = header.trim();
            let member = header
                .rsplit_once('(')
                .and_then(|(_, member)| member.strip_suffix(')'))
                .map_or(header, str::trim);
            object = is_object(member);
            checked += usize::from(object);
        } else if object {
            found.extend(string(line));
        }
    }
    (checked, found)
}

/// The strings of the `.comment` section of `object`, and the number of
/// checked members: one for a plain object, and one for each `.o` member of
/// an `rlib` archive. `readelf` prefixes each archive member with a
/// `File: <archive>(<member>)` header; strings of non-`.o` members (such as
/// the `lib.rmeta` and `lib.rmeta-link` wrappers of an `rlib`) are skipped.
fn strings(object: &Path) -> Result<(usize, Vec<String>), Failure> {
    let dumped = dump(object)?;
    if object
        .extension()
        .is_none_or(|extension| extension != "rlib")
    {
        return Ok((1, dumped.lines().filter_map(string).collect()));
    }
    Ok(archive(&dumped))
}

fn files(out: &Path) -> Result<Vec<PathBuf>, Failure> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(out)
        .map_err(|error| Failure::at(out, error))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::at(out, error))?
        .into_iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "o" || ext == "rlib")
        })
        .collect();
    found.sort();
    Ok(found)
}

/// The lane that the objects of a forced launch name in `.comment`,
/// covering both plain objects and the `.o` members of `rlib` archives. A
/// forced launch that leaves no object, or no `.o` member in any `rlib`, is
/// a tool error.
pub(crate) fn comment(out: &Path) -> Result<Comment, Failure> {
    let found = files(out)?;
    let mut checked = 0;
    let mut reference = false;
    for path in &found {
        let (count, texts) = strings(path)?;
        checked += count;
        if texts.iter().any(|text| text.starts_with(PREFIX)) {
            reference = true;
        }
    }
    if checked == 0 {
        return Err(Failure::tool(format!(
            "{}: no object of the forced launch",
            out.display()
        )));
    }
    Ok(if reference {
        Comment::Reference
    } else {
        Comment::Product
    })
}
