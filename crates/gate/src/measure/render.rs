//! TOML output without the `display` feature of `toml`.

use std::fmt::Write as _;
use std::path::Path;

use super::{MEASUREMENT_FAILED, Table};
use crate::failure::Failure;

pub(super) fn write_table(path: &Path, table: &Table) -> Result<(), Failure> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    }
    let text = render_table(table);
    let tmp = path.with_extension(format!(
        "toml.tmp-{}",
        platform::process::current_process_id()
    ));
    std::fs::write(&tmp, text).map_err(|_| Failure::tool(MEASUREMENT_FAILED))?;
    std::fs::rename(&tmp, path).map_err(|_| Failure::tool(MEASUREMENT_FAILED))
}

fn render_table(table: &Table) -> String {
    let mut out = String::new();
    render_into(&mut out, table, "");
    out
}

fn render_into(out: &mut String, table: &Table, path: &str) {
    for (key, value) in table {
        if !is_table_like(value) {
            let _ = writeln!(out, "{} = {}", render_key(key), render_value(value));
        }
    }
    render_subtables(out, table, path);
    render_array_tables(out, table, path);
}

fn sub_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        render_key(key)
    } else {
        format!("{path}.{}", render_key(key))
    }
}

fn render_subtables(out: &mut String, table: &Table, path: &str) {
    for (key, value) in table {
        let toml::Value::Table(inner) = value else {
            continue;
        };
        let sub = sub_path(path, key);
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "[{sub}]");
        render_into(out, inner, &sub);
    }
}

fn render_array_tables(out: &mut String, table: &Table, path: &str) {
    for (key, value) in table {
        let toml::Value::Array(items) = value else {
            continue;
        };
        if !is_table_like(value) {
            continue;
        }
        let sub = sub_path(path, key);
        render_array_items(out, items, &sub);
    }
}

fn render_array_items(out: &mut String, items: &[toml::Value], sub: &str) {
    for item in items {
        let toml::Value::Table(inner) = item else {
            continue;
        };
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "[[{sub}]]");
        render_into(out, inner, sub);
    }
}

fn is_table_like(value: &toml::Value) -> bool {
    match value {
        toml::Value::Table(_) => true,
        toml::Value::Array(items) => {
            !items.is_empty()
                && items
                    .iter()
                    .all(|item| matches!(item, toml::Value::Table(_)))
        }
        _ => false,
    }
}

fn render_value(value: &toml::Value) -> String {
    match value {
        toml::Value::String(text) => quoted(text),
        toml::Value::Integer(number) => number.to_string(),
        toml::Value::Float(number) => float_string(*number),
        toml::Value::Boolean(flag) => flag.to_string(),
        toml::Value::Datetime(moment) => moment.to_string(),
        toml::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(render_value).collect();
            format!("[{}]", parts.join(", "))
        }
        toml::Value::Table(table) => render_inline(table),
    }
}

fn render_inline(table: &Table) -> String {
    let parts: Vec<String> = table
        .iter()
        .map(|(key, value)| format!("{} = {}", render_key(key), render_value(value)))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

fn render_key(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if bare { key.to_string() } else { quoted(key) }
}

fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        if let Some(escape) = short_escape(ch) {
            out.push_str(escape);
        } else if ch.is_control() {
            let _ = write!(out, "\\u{:04X}", u32::from(ch));
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

fn short_escape(ch: char) -> Option<&'static str> {
    match ch {
        '"' => Some("\\\""),
        '\\' => Some("\\\\"),
        '\n' => Some("\\n"),
        '\r' => Some("\\r"),
        '\t' => Some("\\t"),
        '\u{0008}' => Some("\\b"),
        '\u{000c}' => Some("\\f"),
        _ => None,
    }
}

fn float_string(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    let mut text = value.to_string();
    if !text.contains('.') {
        if let Some(pos) = text.find(['e', 'E']) {
            text.insert_str(pos, ".0");
        } else {
            text.push_str(".0");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{Table, render_table};

    #[test]
    fn rendered_table_parses_back_to_the_same_value() {
        round_trip(
            r#"
top = 1
ratio = 2.0
huge = 1e300
flag = true
when = 2026-01-02T03:04:05Z
"odd key.x" = "q\"b\\s\nl\tt\u0001"
empty = []
mixed = [1, { a = [{ b = 2 }, 3] }]

[clean_check]
runs_s = [1.0, 1.5]

[budgets."depot-ubuntu-24.04".deep]
budget_s = 3

[[target]]
name = "BT1"

[target.sub]
v = 1

[[target]]
name = "BT2"

[empty_table]
"#,
        );
    }

    fn round_trip(source: &str) {
        let table: Table = source.parse().expect("source parses");
        let text = render_table(&table);
        let back: Table = text.parse().expect("rendered text parses");
        assert_eq!(back, table, "{text}");
    }
}
