//! The small TOML structure parser used for Cargo target configuration.

use std::io;

mod string;

#[derive(Debug, PartialEq)]
pub enum Value {
    String(String),
    Boolean(bool),
    Array(Vec<Value>),
    Table(Vec<(Vec<String>, Value)>),
    Other,
}

#[derive(Debug, PartialEq)]
pub struct KeyValue {
    pub path: Vec<String>,
    pub value: Value,
}

#[derive(Debug, PartialEq)]
pub struct KeyValueRef<'a> {
    pub path: Vec<String>,
    pub value: &'a Value,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn error(message: &str) -> io::Error {
    invalid(message)
}

struct Parser<'a> {
    input: &'a [u8],
    position: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Parser<'a> {
        Parser {
            input: text.as_bytes(),
            position: 0,
            depth: 0,
        }
    }

    fn done(&self) -> bool {
        self.position == self.input.len()
    }

    fn byte(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }

    fn starts(&self, text: &str) -> bool {
        self.input[self.position..].starts_with(text.as_bytes())
    }

    fn take(&mut self, count: usize) {
        self.position += count;
    }
}

fn skip_inline_space(parser: &mut Parser<'_>) {
    while matches!(parser.byte(), Some(b' ' | b'\t')) {
        parser.take(1);
    }
}

fn skip_layout(parser: &mut Parser<'_>, newlines: bool) {
    loop {
        let start = parser.position;
        skip_inline_space(parser);
        if newlines {
            newline(parser);
        }
        comment(parser);
        if parser.position == start {
            break;
        }
    }
}

fn comment(parser: &mut Parser<'_>) {
    if parser.byte() != Some(b'#') {
        return;
    }
    while !matches!(parser.byte(), None | Some(b'\r' | b'\n')) {
        parser.take(1);
    }
}

fn end_line(parser: &mut Parser<'_>) -> io::Result<()> {
    skip_inline_space(parser);
    comment(parser);
    if parser.done() {
        return Ok(());
    }
    if newline(parser) {
        return Ok(());
    }
    Err(error("expected the end of a TOML line"))
}

fn newline(parser: &mut Parser<'_>) -> bool {
    if parser.byte() == Some(b'\r') && parser.input.get(parser.position + 1) == Some(&b'\n') {
        parser.take(2);
        return true;
    }
    if parser.byte() == Some(b'\n') {
        parser.take(1);
        return true;
    }
    false
}

fn key(parser: &mut Parser<'_>) -> io::Result<Vec<String>> {
    key_layout(parser, false)
}

fn key_layout(parser: &mut Parser<'_>, newlines: bool) -> io::Result<Vec<String>> {
    let mut path = Vec::new();
    loop {
        skip_space(parser, newlines);
        path.push(key_segment(parser)?);
        skip_space(parser, newlines);
        if parser.byte() != Some(b'.') {
            return Ok(path);
        }
        parser.take(1);
    }
}

fn skip_space(parser: &mut Parser<'_>, newlines: bool) {
    if newlines {
        skip_layout(parser, true);
    } else {
        skip_inline_space(parser);
    }
}

fn key_segment(parser: &mut Parser<'_>) -> io::Result<String> {
    match parser.byte() {
        Some(b'"') => string::basic_string(parser, false),
        Some(b'\'') => string::literal_string(parser, false),
        Some(byte) if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-') => {
            bare_key(parser)
        }
        _ => Err(error("expected a TOML key")),
    }
}

fn bare_key(parser: &mut Parser<'_>) -> io::Result<String> {
    let start = parser.position;
    while parser
        .byte()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        parser.take(1);
    }
    let text = std::str::from_utf8(&parser.input[start..parser.position])
        .map_err(|_| error("TOML key is not UTF-8"))?;
    Ok(text.to_owned())
}

fn header(parser: &mut Parser<'_>) -> io::Result<Vec<String>> {
    let array = parser.starts("[[");
    parser.take(if array { 2 } else { 1 });
    let path = key(parser)?;
    skip_inline_space(parser);
    if parser.byte() != Some(b']') {
        return Err(error("expected the end of a TOML table header"));
    }
    parser.take(1);
    if array && parser.byte() != Some(b']') {
        return Err(error("expected the end of a TOML array-table header"));
    }
    if array {
        parser.take(1);
    }
    end_line(parser)?;
    Ok(path)
}

fn key_value(parser: &mut Parser<'_>) -> io::Result<(Vec<String>, Value)> {
    let path = key(parser)?;
    skip_inline_space(parser);
    if parser.byte() != Some(b'=') {
        return Err(error("expected = after a TOML key"));
    }
    parser.take(1);
    skip_inline_space(parser);
    let value = value(parser)?;
    end_line(parser)?;
    Ok((path, value))
}

fn value(parser: &mut Parser<'_>) -> io::Result<Value> {
    match parser.byte() {
        Some(b'"') => string::basic_string(parser, true).map(Value::String),
        Some(b'\'') => string::literal_string(parser, true).map(Value::String),
        Some(b'[') => array(parser),
        Some(b'{') => inline_table(parser),
        Some(_) => scalar(parser),
        None => Err(error("expected a TOML value")),
    }
}

fn array(parser: &mut Parser<'_>) -> io::Result<Value> {
    enter_container(parser)?;
    let result = array_inner(parser);
    parser.depth -= 1;
    result
}

fn array_inner(parser: &mut Parser<'_>) -> io::Result<Value> {
    parser.take(1);
    let mut values = Vec::new();
    loop {
        skip_layout(parser, true);
        if parser.byte() == Some(b']') {
            parser.take(1);
            return Ok(Value::Array(values));
        }
        values.push(value(parser)?);
        skip_layout(parser, true);
        match parser.byte() {
            Some(b',') => parser.take(1),
            Some(b']') => {
                parser.take(1);
                return Ok(Value::Array(values));
            }
            _ => return Err(error("expected a comma or the end of a TOML array")),
        }
    }
}

fn inline_table(parser: &mut Parser<'_>) -> io::Result<Value> {
    enter_container(parser)?;
    let result = inline_table_inner(parser);
    parser.depth -= 1;
    result
}

fn inline_table_inner(parser: &mut Parser<'_>) -> io::Result<Value> {
    parser.take(1);
    let mut entries = Vec::new();
    loop {
        skip_layout(parser, true);
        if parser.byte() == Some(b'}') {
            parser.take(1);
            return Ok(Value::Table(entries));
        }
        inline_table_entry(parser, &mut entries)?;
        skip_layout(parser, true);
        match parser.byte() {
            Some(b',') => parser.take(1),
            Some(b'}') => {
                parser.take(1);
                return Ok(Value::Table(entries));
            }
            _ => return Err(error("expected a comma or the end of a TOML inline table")),
        }
    }
}

fn inline_table_entry(
    parser: &mut Parser<'_>,
    entries: &mut Vec<(Vec<String>, Value)>,
) -> io::Result<()> {
    let path = key_layout(parser, true)?;
    skip_layout(parser, true);
    if parser.byte() != Some(b'=') {
        return Err(error("expected = in a TOML inline table"));
    }
    parser.take(1);
    skip_layout(parser, true);
    let value = value(parser)?;
    entries.push((path, value));
    Ok(())
}

fn enter_container(parser: &mut Parser<'_>) -> io::Result<()> {
    if parser.depth == 80 {
        return Err(error("TOML container nesting exceeds the depth limit"));
    }
    parser.depth += 1;
    Ok(())
}

fn scalar(parser: &mut Parser<'_>) -> io::Result<Value> {
    let start = parser.position;
    while let Some(byte) = parser.byte() {
        if matches!(byte, b',' | b']' | b'}' | b'\r' | b'\n' | b'#') {
            break;
        }
        parser.take(1);
    }
    let text = std::str::from_utf8(&parser.input[start..parser.position])
        .map_err(|_| error("TOML scalar is not UTF-8"))?
        .trim();
    if text.is_empty() {
        return Err(error("expected a TOML scalar value"));
    }
    Ok(match text {
        "true" => Value::Boolean(true),
        "false" => Value::Boolean(false),
        _ => Value::Other,
    })
}

pub fn parse(text: &str) -> io::Result<Vec<KeyValue>> {
    let mut parser = Parser::new(text);
    let mut table = Vec::new();
    let mut key_values = Vec::new();
    loop {
        skip_layout(&mut parser, true);
        if parser.done() {
            return Ok(key_values);
        }
        if parser.byte() == Some(b'[') {
            table = header(&mut parser)?;
            continue;
        }
        let (path, value) = key_value(&mut parser)?;
        let mut full_path = table.clone();
        full_path.extend(path);
        key_values.push(KeyValue {
            path: full_path,
            value,
        });
    }
}

pub fn flatten(key_values: &[KeyValue]) -> Vec<KeyValueRef<'_>> {
    let mut flattened = Vec::new();
    for key_value in key_values {
        flatten_value(key_value.path.clone(), &key_value.value, &mut flattened);
    }
    flattened
}

fn flatten_value<'a>(path: Vec<String>, value: &'a Value, flattened: &mut Vec<KeyValueRef<'a>>) {
    if let Value::Table(entries) = value {
        for (suffix, value) in entries {
            let mut child = path.clone();
            child.extend(suffix.iter().cloned());
            flatten_value(child, value, flattened);
        }
    } else {
        flattened.push(KeyValueRef { path, value });
    }
}
#[cfg(test)]
mod tests {
    use super::parse;

    fn nested_arrays(depth: usize) -> String {
        let mut text = String::from("value = ");
        text.push_str(&"[".repeat(depth));
        text.push('1');
        text.push_str(&"]".repeat(depth));
        text.push('\n');
        text
    }

    #[test]
    fn container_depth_at_the_limit_is_accepted() {
        check_container_depth_at_the_limit_is_accepted();
    }

    fn check_container_depth_at_the_limit_is_accepted() {
        assert!(parse(&nested_arrays(80)).is_ok());
    }

    #[test]
    fn container_depth_beyond_the_limit_is_rejected() {
        check_container_depth_beyond_the_limit_is_rejected();
    }

    fn check_container_depth_beyond_the_limit_is_rejected() {
        assert!(parse(&nested_arrays(81)).is_err());
    }
}
