use std::cmp::Reverse;
use std::rc::Rc;

use super::{CrabinaryError, Path, TomlNode, manifest_err, read_string_array};

pub(super) fn check_cfg<'a>(features: impl Iterator<Item = &'a String>) -> [String; 4] {
    let mut values = String::from("cfg(feature, values(");
    let mut separator = "";
    for name in features {
        values.push_str(separator);
        separator = ", ";
        values.push('"');
        values.extend(name.escape_debug());
        values.push('"');
    }
    values.push_str("))");
    [
        "--check-cfg".to_owned(),
        "cfg(docsrs,test)".to_owned(),
        "--check-cfg".to_owned(),
        values,
    ]
}

pub(super) fn parse(
    path: &Path,
    table: Option<TomlNode<'_>>,
    inherited: Option<&Rc<[String]>>,
) -> Result<Option<Rc<[String]>>, CrabinaryError> {
    let Some(table) = table else {
        return Ok(None);
    };
    if !table.is_table() {
        return Err(manifest_err(
            path,
            table.line(),
            "expected lint table".to_owned(),
        ));
    }
    if let Some(workspace) = table.get("workspace") {
        if workspace.as_bool() != Some(true) || table.len() != 1 {
            return Err(manifest_err(
                path,
                workspace.line(),
                "`lints.workspace = true` must be the only lint setting".to_owned(),
            ));
        }
        return inherited.cloned().map(Some).ok_or_else(|| {
            manifest_err(
                path,
                workspace.line(),
                "missing `[workspace.lints]`".to_owned(),
            )
        });
    }
    let mut scratch = String::new();
    let mut levels = Vec::new();
    for tool in table.children() {
        if !tool.is_table() {
            return Err(manifest_err(
                path,
                tool.line(),
                format!("expected lint table for {}", tool.key()),
            ));
        }
        if tool.key() == "cargo" {
            continue;
        }
        for lint in tool.children() {
            let name = lint.key();
            if name.contains("::") {
                return Err(manifest_err(
                    path,
                    lint.line(),
                    format!("lint {name} must use its own tool table"),
                ));
            }
            let priority = match lint.get("priority") {
                Some(node) => node
                    .as_i64()
                    .and_then(|p| i8::try_from(p).ok())
                    .ok_or_else(|| {
                        manifest_err(
                            path,
                            node.line(),
                            format!("invalid priority for lint {name}"),
                        )
                    })?,
                None => 0,
            };
            let level = lint.get("level").unwrap_or(lint);
            let level = level
                .as_str(&mut scratch)
                .map_err(|e| manifest_err(path, level.line(), e.to_string()))?;
            if !matches!(level, "allow" | "warn" | "deny" | "forbid") {
                return Err(manifest_err(
                    path,
                    lint.line(),
                    format!("invalid level for lint {name}"),
                ));
            }
            let flag = if tool.key() == "rust" {
                format!("--{level}={name}")
            } else {
                format!("--{level}={}::{name}", tool.key())
            };
            levels.push((priority, Reverse(name), flag));
        }
    }
    levels.sort_unstable();
    let mut flags: Vec<_> = levels.into_iter().map(|(_, _, flag)| flag).collect();
    if let Some(checks) = table
        .get("rust")
        .and_then(|rust| rust.get("unexpected_cfgs"))
        .and_then(|lint| lint.get("check-cfg"))
    {
        for cfg in read_string_array(path, checks, "check-cfg", &mut scratch)? {
            flags.push("--check-cfg".to_owned());
            flags.push(cfg);
        }
    }
    Ok(Some(flags.into()))
}
