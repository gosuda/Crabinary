//! Cargo configuration `include` directive parsing.

use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;

use super::toml::{KeyValueRef, Value};
use super::{Include, invalid, single_value};

fn table_string<'a>(entries: &'a [(Vec<String>, Value)], key: &str) -> Option<&'a str> {
    entries.iter().find_map(|(path, value)| {
        if path.len() == 1
            && path[0] == key
            && let Value::String(text) = value
        {
            return Some(text.as_str());
        }
        None
    })
}

fn table_boolean(entries: &[(Vec<String>, Value)], key: &str) -> io::Result<Option<bool>> {
    let Some((_, value)) = entries
        .iter()
        .find(|(path, _)| path.len() == 1 && path[0] == key)
    else {
        return Ok(None);
    };
    if let Value::Boolean(value) = value {
        return Ok(Some(*value));
    }
    Err(invalid("cargo config include optional is not a boolean"))
}

pub(crate) fn include_paths(entries: &[KeyValueRef<'_>]) -> io::Result<Vec<Include>> {
    let Some(include) = single_value(entries, &["include"])? else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = include else {
        return Err(invalid("cargo config include is not an array"));
    };
    let mut includes = Vec::new();
    for item in items {
        let (path, optional) = include_item(item)?;
        includes.push(Include {
            path: include_path(path)?,
            optional,
        });
    }
    Ok(includes)
}

fn include_item(item: &Value) -> io::Result<(&str, bool)> {
    if let Value::String(path) = item {
        return Ok((path, false));
    }
    let Value::Table(table) = item else {
        return Err(invalid(
            "cargo config include item is not a string or table",
        ));
    };
    let path = table_string(table, "path")
        .ok_or_else(|| invalid("cargo config include table is missing a string path"))?;
    let optional = table_boolean(table, "optional")?.unwrap_or(false);
    Ok((path, optional))
}

fn include_path(path: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(path);
    if path.extension() != Some(OsStr::new("toml")) {
        return Err(invalid("cargo config include path does not end in .toml"));
    }
    if let Some(text) = path.to_str() {
        if text.contains(['*', '?', '[', ']']) {
            return Err(invalid("cargo config include path contains a glob pattern"));
        }
        if text.contains(['{', '}']) {
            return Err(invalid(
                "cargo config include path contains template braces",
            ));
        }
    }
    Ok(path)
}
