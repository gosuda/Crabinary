use std::io;

use super::{Parser, error, newline, skip_inline_space};

const SIMPLE_ESCAPES: &[(u8, char)] = &[
    (b'b', '\u{8}'),
    (b't', '\t'),
    (b'n', '\n'),
    (b'f', '\u{c}'),
    (b'r', '\r'),
    (b'e', '\u{1b}'),
    (b'"', '"'),
    (b'\\', '\\'),
];

fn input_text<'a>(parser: &Parser<'a>, start: usize) -> io::Result<&'a str> {
    std::str::from_utf8(&parser.input[start..parser.position])
        .map_err(|_| error("TOML string is not UTF-8"))
}

fn push_input(parser: &Parser<'_>, output: &mut String, start: usize) -> io::Result<()> {
    output.push_str(input_text(parser, start)?);
    Ok(())
}

pub(super) fn literal_string(
    parser: &mut Parser<'_>,
    multiline_allowed: bool,
) -> io::Result<String> {
    if multiline_allowed && parser.starts("'''") {
        return multiline_literal_string(parser);
    }
    parser.take(1);
    let start = parser.position;
    while let Some(byte) = parser.byte() {
        if byte == b'\'' {
            let text = input_text(parser, start)?.to_owned();
            parser.take(1);
            return Ok(text);
        }
        if matches!(byte, b'\r' | b'\n') {
            return Err(error("newline in a single-line TOML literal string"));
        }
        parser.take(1);
    }
    Err(error("unterminated TOML literal string"))
}

fn multiline_literal_string(parser: &mut Parser<'_>) -> io::Result<String> {
    parser.take(3);
    newline(parser);
    let mut output = String::new();
    let mut start = parser.position;
    while !parser.done() {
        if parser.byte() != Some(b'\'') {
            parser.take(1);
            continue;
        }
        let closed = multiline_literal_quote(parser, &mut output, start)?;
        start = parser.position;
        if closed {
            return Ok(output);
        }
    }
    Err(error("unterminated multiline TOML literal string"))
}

fn multiline_literal_quote(
    parser: &mut Parser<'_>,
    output: &mut String,
    start: usize,
) -> io::Result<bool> {
    push_input(parser, output, start)?;
    let quotes = quote_run(parser, b'\'');
    if quotes < 3 {
        output.push_str(&"'".repeat(quotes));
        return Ok(false);
    }
    if quotes > 5 {
        return Err(error("too many quotes in a multiline TOML literal string"));
    }
    output.push_str(&"'".repeat(quotes - 3));
    Ok(true)
}

fn quote_run(parser: &mut Parser<'_>, quote: u8) -> usize {
    let mut count = 0;
    while parser.byte() == Some(quote) {
        parser.take(1);
        count += 1;
    }
    count
}

pub(super) fn basic_string(parser: &mut Parser<'_>, multiline_allowed: bool) -> io::Result<String> {
    if multiline_allowed && parser.starts("\"\"\"") {
        return multiline_basic_string(parser);
    }
    parser.take(1);
    let mut output = String::new();
    let mut start = parser.position;
    while let Some(byte) = parser.byte() {
        if byte == b'"' {
            push_input(parser, &mut output, start)?;
            parser.take(1);
            return Ok(output);
        }
        if matches!(byte, b'\r' | b'\n') {
            return Err(error("newline in a single-line TOML basic string"));
        }
        if byte == b'\\' {
            start = escaped_fragment(parser, &mut output, start)?;
            continue;
        }
        parser.take(1);
    }
    Err(error("unterminated TOML basic string"))
}

fn escaped_fragment(
    parser: &mut Parser<'_>,
    output: &mut String,
    start: usize,
) -> io::Result<usize> {
    push_input(parser, output, start)?;
    escape(parser, output)?;
    Ok(parser.position)
}

fn multiline_basic_string(parser: &mut Parser<'_>) -> io::Result<String> {
    parser.take(3);
    newline(parser);
    let mut output = String::new();
    let mut start = parser.position;
    while !parser.done() {
        let byte = parser.byte();
        if byte != Some(b'"') && byte != Some(b'\\') {
            parser.take(1);
            continue;
        }
        if byte == Some(b'\\') {
            start = multiline_escape(parser, &mut output, start)?;
            continue;
        }
        let closed = multiline_basic_quote(parser, &mut output, start)?;
        start = parser.position;
        if closed {
            return Ok(output);
        }
    }
    Err(error("unterminated multiline TOML basic string"))
}

fn multiline_basic_quote(
    parser: &mut Parser<'_>,
    output: &mut String,
    start: usize,
) -> io::Result<bool> {
    push_input(parser, output, start)?;
    let quotes = quote_run(parser, b'"');
    if quotes < 3 {
        output.push_str(&"\"".repeat(quotes));
        return Ok(false);
    }
    if quotes > 5 {
        return Err(error("too many quotes in a multiline TOML basic string"));
    }
    output.push_str(&"\"".repeat(quotes - 3));
    Ok(true)
}

fn multiline_escape(
    parser: &mut Parser<'_>,
    output: &mut String,
    start: usize,
) -> io::Result<usize> {
    push_input(parser, output, start)?;
    if escaped_newline(parser) {
        return Ok(parser.position);
    }
    escape(parser, output)?;
    Ok(parser.position)
}

fn escaped_newline(parser: &mut Parser<'_>) -> bool {
    let start = parser.position;
    parser.take(1);
    skip_inline_space(parser);
    if !newline(parser) {
        parser.position = start;
        return false;
    }
    loop {
        skip_inline_space(parser);
        if !newline(parser) {
            return true;
        }
    }
}

fn escape(parser: &mut Parser<'_>, output: &mut String) -> io::Result<()> {
    parser.take(1);
    let Some(kind) = parser.byte() else {
        return Err(error("unterminated TOML escape"));
    };
    parser.take(1);
    if let Some((_, escaped)) = SIMPLE_ESCAPES.iter().find(|(escape, _)| *escape == kind) {
        output.push(*escaped);
        return Ok(());
    }
    match kind {
        b'x' => hex_escape(parser, output, 2),
        b'u' => hex_escape(parser, output, 4),
        b'U' => hex_escape(parser, output, 8),
        _ => Err(error("unknown TOML escape")),
    }
}

fn hex_escape(parser: &mut Parser<'_>, output: &mut String, digits: usize) -> io::Result<()> {
    if parser.position + digits > parser.input.len() {
        return Err(error("short TOML unicode escape"));
    }
    let end = parser.position + digits;
    let text = std::str::from_utf8(&parser.input[parser.position..end])
        .map_err(|_| error("TOML unicode escape is not UTF-8"))?;
    let value = u32::from_str_radix(text, 16)
        .map_err(|_| error("TOML unicode escape is not hexadecimal"))?;
    parser.position = end;
    if digits == 2 && value > 0x7f {
        return Err(error("TOML byte escape is outside ASCII"));
    }
    let escaped = char::from_u32(value).ok_or_else(|| error("TOML unicode escape is invalid"))?;
    output.push(escaped);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::super::Value;
    use super::super::{Parser, value};

    fn multiline_value(text: &str) -> Value {
        let mut parser = Parser::new(text);
        value(&mut parser).unwrap()
    }

    #[test]
    fn interior_quotes_in_multiline_basic_strings_are_not_duplicated() {
        check_interior_quotes_in_multiline_basic_strings_are_not_duplicated();
    }

    fn check_interior_quotes_in_multiline_basic_strings_are_not_duplicated() {
        assert_eq!(
            multiline_value("\"\"\"before\"after\"\"\""),
            Value::String("before\"after".to_owned())
        );
    }

    #[test]
    fn interior_quotes_in_multiline_literal_strings_are_not_duplicated() {
        check_interior_quotes_in_multiline_literal_strings_are_not_duplicated();
    }

    fn check_interior_quotes_in_multiline_literal_strings_are_not_duplicated() {
        assert_eq!(
            multiline_value("'''before'after'''"),
            Value::String("before'after".to_owned())
        );
    }
}
