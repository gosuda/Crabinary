use super::{
    CrabinaryError, Parser, StrEncoding, TextRef, TomlValueKind, is_toml_control, narrow_u32,
    pack_u32, toml_err,
};

impl Parser<'_, '_> {
    pub(super) fn scan_string_key(&mut self, quote: u8) -> Result<TextRef, CrabinaryError> {
        let (start, end, escaped) = self.scan_string_span(quote, false)?;
        if !escaped {
            return Ok(TextRef::Source {
                start: narrow_u32(start),
                len: narrow_u32(end - start),
            });
        }
        let arena_start = self.arena.key_buf.len();
        let raw = self.src.get(start..end).unwrap_or("");
        decode_basic_escapes(raw, &mut self.arena.key_buf)?;
        Ok(TextRef::Arena {
            start: narrow_u32(arena_start),
            len: narrow_u32(self.arena.key_buf.len() - arena_start),
        })
    }

    pub(super) fn parse_string_scalar(
        &mut self,
        quote: u8,
    ) -> Result<(TomlValueKind, u64, StrEncoding), CrabinaryError> {
        let multi = self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote);
        let (start, end, needs_decode) = self.scan_string_span(quote, multi)?;
        let encoding = if !needs_decode {
            StrEncoding::Raw
        } else if quote == b'\'' {
            StrEncoding::LiteralMultiNorm
        } else if multi {
            StrEncoding::BasicMultiEscaped
        } else {
            StrEncoding::BasicSingleEscaped
        };
        Ok((TomlValueKind::String, pack_u32(start, end), encoding))
    }

    fn scan_string_span(
        &mut self,
        quote: u8,
        multi: bool,
    ) -> Result<(usize, usize, bool), CrabinaryError> {
        self.at += if multi { 3 } else { 1 };
        if multi {
            self.newline()?;
        }
        let content_start = self.at;
        let mut needs_decode = false;
        loop {
            match self.peek() {
                None => return Err(self.unexpected(self.at, "closing quote")),
                Some(byte) if byte == quote => {
                    if !multi {
                        let end = self.at;
                        self.at += 1;
                        return Ok((content_start, end, needs_decode));
                    }
                    let quotes = self
                        .src
                        .as_bytes()
                        .get(self.at..)
                        .map_or(0, |s| s.iter().take_while(|&&byte| byte == quote).count());
                    if quotes < 3 {
                        self.at += quotes;
                        continue;
                    }
                    if quotes > 5 {
                        return Err(self.unexpected(self.at + 5, "end of string"));
                    }
                    self.at += quotes;
                    return Ok((content_start, self.at - 3, needs_decode));
                }
                Some(b'\\') if quote == b'"' => {
                    needs_decode = true;
                    self.validate_escape(multi)?;
                }
                Some(b'\n') if multi => self.at += 1,
                Some(b'\r') if multi => {
                    needs_decode = true;
                    self.newline()?;
                }
                Some(_) => self.consume_string_char()?,
            }
        }
    }

    fn consume_string_char(&mut self) -> Result<(), CrabinaryError> {
        match self.char_at(self.at) {
            Some(ch) if is_toml_control(ch) => {
                Err(self.err(self.at, format!("control character {ch:?} in string")))
            }
            Some(ch) => {
                self.at += ch.len_utf8();
                Ok(())
            }
            None => Err(self.unexpected(self.at, "closing quote")),
        }
    }

    fn validate_escape(&mut self, multi: bool) -> Result<(), CrabinaryError> {
        let slash = self.at;
        match self.peek_at(1) {
            None => Err(self.unexpected(slash + 1, "escape character")),
            Some(b'b' | b't' | b'n' | b'f' | b'r' | b'e' | b'"' | b'\\') => {
                self.at += 2;
                Ok(())
            }
            Some(b'x') => self.validate_unicode_escape(2),
            Some(b'u') => self.validate_unicode_escape(4),
            Some(b'U') => self.validate_unicode_escape(8),
            Some(b' ' | b'\t' | b'\n' | b'\r') if multi => self.skip_line_ending_backslash(slash),
            Some(_) => {
                let found = self.char_at(slash + 1).unwrap_or('?');
                Err(self.err(slash + 1, format!("invalid TOML escape `\\{found}`")))
            }
        }
    }

    fn skip_line_ending_backslash(&mut self, slash: usize) -> Result<(), CrabinaryError> {
        self.at += 1;
        self.spaces();
        if !self.newline()? {
            return Err(self.err(slash + 1, "invalid whitespace escape in multiline string"));
        }
        loop {
            self.spaces();
            if !self.newline()? {
                return Ok(());
            }
        }
    }

    fn validate_unicode_escape(&mut self, digits: usize) -> Result<(), CrabinaryError> {
        let start = self.at + 2;
        let mut value = 0_u32;
        for idx in 0..digits {
            let Some(byte) = self.src.as_bytes().get(start + idx).copied() else {
                return Err(self.unexpected(start + idx, "hex digit"));
            };
            let Some(d) = char::from(byte).to_digit(16) else {
                return Err(self.unexpected(start + idx, "hex digit"));
            };
            value = value * 16 + d;
        }
        if char::from_u32(value).is_none() {
            return Err(self.err(self.at, format!("U+{value:04X} is not a Unicode scalar")));
        }
        self.at = start + digits;
        Ok(())
    }
}

pub(super) fn decode_basic_escapes(raw: &str, out: &mut String) -> Result<(), CrabinaryError> {
    let bytes = raw.as_bytes();
    let mut i = 0_usize;
    let mut run = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            push_slice(out, raw, run, i);
            out.push('\n');
            i += 2;
            run = i;
            continue;
        }
        if bytes[i] == b'\\' {
            push_slice(out, raw, run, i);
            i = decode_escape_at(raw, i, out)?;
            run = i;
            continue;
        }
        i += 1;
    }
    push_slice(out, raw, run, bytes.len());
    Ok(())
}

fn decode_escape_at(raw: &str, slash: usize, out: &mut String) -> Result<usize, CrabinaryError> {
    let bytes = raw.as_bytes();
    match bytes.get(slash + 1) {
        Some(b'b') => out.push('\u{8}'),
        Some(b't') => out.push('\t'),
        Some(b'n') => out.push('\n'),
        Some(b'f') => out.push('\u{c}'),
        Some(b'r') => out.push('\r'),
        Some(b'e') => out.push('\u{1b}'),
        Some(b'"') => out.push('"'),
        Some(b'\\') => out.push('\\'),
        Some(b'x') => return decode_hex_escape(raw, slash + 2, 2, out),
        Some(b'u') => return decode_hex_escape(raw, slash + 2, 4, out),
        Some(b'U') => return decode_hex_escape(raw, slash + 2, 8, out),
        Some(b' ' | b'\t' | b'\n' | b'\r') => return Ok(skip_ws_newlines(bytes, slash + 1)),
        _ => return Err(toml_err(raw, slash, "invalid TOML escape")),
    }
    Ok(slash + 2)
}

fn decode_hex_escape(
    raw: &str,
    start: usize,
    digits: usize,
    out: &mut String,
) -> Result<usize, CrabinaryError> {
    let slice = raw
        .get(start..start + digits)
        .ok_or_else(|| toml_err(raw, start, "truncated unicode escape"))?;
    let val =
        u32::from_str_radix(slice, 16).map_err(|_| toml_err(raw, start, "invalid hex escape"))?;
    let ch = char::from_u32(val).ok_or_else(|| toml_err(raw, start, "invalid unicode scalar"))?;
    out.push(ch);
    Ok(start + digits)
}

fn skip_ws_newlines(bytes: &[u8], mut i: usize) -> usize {
    while let Some(&b) = bytes.get(i) {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        } else {
            break;
        }
    }
    i
}

pub(super) fn normalize_crlf_into(raw: &str, out: &mut String) {
    let mut lines = raw.split("\r\n");
    if let Some(first) = lines.next() {
        out.push_str(first);
    }
    for line in lines {
        out.push('\n');
        out.push_str(line);
    }
}

fn push_slice(out: &mut String, raw: &str, start: usize, end: usize) {
    if let Some(chunk) = raw.get(start..end) {
        out.push_str(chunk);
    }
}
