//! Evaluation of Cargo `cfg(...)` target predicates against pinned `rustc --print=cfg`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub(super) struct TargetCfgFacts {
    flags: HashSet<String>,
    pairs: HashSet<(String, String)>,
}

impl TargetCfgFacts {
    pub(super) fn query(triple: &str, extra_flags: &[String]) -> Self {
        let mut facts = Self {
            flags: HashSet::new(),
            pairs: HashSet::new(),
        };
        let queried = query_rustc_cfg(triple, extra_flags).or_else(|| {
            (!extra_flags.is_empty())
                .then(|| query_rustc_cfg(triple, &[]))
                .flatten()
        });
        if let Some(stdout) = queried {
            ingest_cfg_output(&mut facts, &stdout);
            return facts;
        }
        facts.ingest_builtin_fallback(triple);
        facts
    }

    pub(super) fn matches_table_key(&self, key: &str) -> bool {
        let trimmed = key.trim();
        let Some(inner) = trimmed
            .strip_prefix("cfg(")
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            return false;
        };
        let mut parser = CfgParser {
            bytes: inner.as_bytes(),
            pos: 0,
            facts: self,
        };
        let Some(val) = parse_expr(&mut parser) else {
            return false;
        };
        skip_ws(&mut parser);
        parser.pos == parser.bytes.len() && val
    }

    fn ingest_builtin_fallback(&mut self, triple: &str) {
        let arch = triple.split('-').next().unwrap_or("");
        if !arch.is_empty() {
            self.pairs
                .insert((String::from("target_arch"), arch.to_owned()));
        }
        if triple.contains("windows") {
            self.flags.insert(String::from("windows"));
            self.pairs
                .insert((String::from("target_os"), String::from("windows")));
            self.pairs
                .insert((String::from("target_family"), String::from("windows")));
        } else if !triple.starts_with("wasm") {
            self.flags.insert(String::from("unix"));
            self.pairs
                .insert((String::from("target_family"), String::from("unix")));
        }
        if triple.contains("linux") {
            self.pairs
                .insert((String::from("target_os"), String::from("linux")));
        } else if triple.contains("darwin") {
            self.pairs
                .insert((String::from("target_os"), String::from("macos")));
        }
    }
}

fn ingest_cfg_output(facts: &mut TargetCfgFacts, text: &str) {
    for raw_line in text.lines() {
        ingest_cfg_line(facts, raw_line.trim());
    }
}

fn ingest_cfg_line(facts: &mut TargetCfgFacts, line: &str) {
    if line.is_empty() {
        return;
    }
    let Some((key, rest)) = line.split_once('=') else {
        facts.flags.insert(line.to_owned());
        return;
    };
    if let Some(val) = unquote_cfg_value(rest.trim()) {
        facts.pairs.insert((key.trim().to_owned(), val));
    }
}

fn query_rustc_cfg(triple: &str, extra_flags: &[String]) -> Option<String> {
    let mut cmd = Command::new(pinned_rustc_executable());
    cmd.args(["--print=cfg", "--target", triple])
        .args(extra_flags)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in crate::policy::REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn pinned_rustc_executable() -> PathBuf {
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    if pinned.is_file() {
        pinned
    } else {
        PathBuf::from("rustc")
    }
}

fn unquote_cfg_value(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    Some(unescape_basic_string(inner))
}

fn unescape_basic_string(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        let next = if ch == '\\' { chars.next() } else { Some(ch) };
        if let Some(item) = next {
            out.push(item);
        }
    }
    out
}

struct CfgParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    facts: &'a TargetCfgFacts,
}

fn skip_ws(parser: &mut CfgParser<'_>) {
    while parser
        .bytes
        .get(parser.pos)
        .is_some_and(u8::is_ascii_whitespace)
    {
        parser.pos += 1;
    }
}

fn consume_char(parser: &mut CfgParser<'_>, expected: u8) -> bool {
    skip_ws(parser);
    if parser.bytes.get(parser.pos) == Some(&expected) {
        parser.pos += 1;
        true
    } else {
        false
    }
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn parse_ident(parser: &mut CfgParser<'_>) -> Option<String> {
    skip_ws(parser);
    let start = parser.pos;
    let count = parser.bytes[start..]
        .iter()
        .take_while(|&&b| is_ident_byte(b))
        .count();
    parser.pos += count;
    (count > 0).then(|| String::from_utf8_lossy(&parser.bytes[start..parser.pos]).into())
}

fn parse_expr(parser: &mut CfgParser<'_>) -> Option<bool> {
    let ident = parse_ident(parser)?;
    if ident == "r"
        && parser
            .bytes
            .get(parser.pos)
            .is_some_and(|b| matches!(b, b'"' | b'#'))
    {
        return None;
    }
    if consume_char(parser, b'(') {
        return parse_call(parser, &ident);
    }
    if consume_char(parser, b'=') {
        let val = parse_string_literal(parser)?;
        return Some(parser.facts.pairs.contains(&(ident, val)));
    }
    Some(parser.facts.flags.contains(&ident))
}

fn parse_call(parser: &mut CfgParser<'_>, name: &str) -> Option<bool> {
    match name {
        "not" => {
            let inner = parse_expr(parser)?;
            consume_char(parser, b')').then_some(!inner)
        }
        "all" => parse_list(parser, true),
        "any" => parse_list(parser, false),
        _ => None,
    }
}

fn combine_bool(is_all: bool, acc: bool, item: bool) -> bool {
    if is_all { acc && item } else { acc || item }
}

fn parse_list(parser: &mut CfgParser<'_>, is_all: bool) -> Option<bool> {
    let mut acc = is_all;
    loop {
        if consume_char(parser, b')') {
            return Some(acc);
        }
        let item = parse_expr(parser)?;
        acc = combine_bool(is_all, acc, item);
        if !consume_char(parser, b',') {
            return consume_char(parser, b')').then_some(acc);
        }
    }
}

fn parse_string_literal(parser: &mut CfgParser<'_>) -> Option<String> {
    skip_ws(parser);
    if parser.bytes.get(parser.pos) == Some(&b'r') {
        return parse_raw_string(parser);
    }
    if !consume_char(parser, b'"') {
        return None;
    }
    parse_quoted_body(parser)
}

fn parse_quoted_body(parser: &mut CfgParser<'_>) -> Option<String> {
    let mut out = Vec::new();
    while let Some(&b) = parser.bytes.get(parser.pos) {
        parser.pos += 1;
        if b == b'"' {
            return String::from_utf8(out).ok();
        }
        let pushed = next_quoted_byte(parser, b)?;
        out.push(pushed);
    }
    None
}

fn next_quoted_byte(parser: &mut CfgParser<'_>, byte: u8) -> Option<u8> {
    if byte != b'\\' {
        return Some(byte);
    }
    let &esc = parser.bytes.get(parser.pos)?;
    parser.pos += 1;
    Some(esc)
}

fn parse_raw_string(parser: &mut CfgParser<'_>) -> Option<String> {
    parser.pos += 1;
    let hashes = parser.bytes[parser.pos..]
        .iter()
        .take_while(|&&b| b == b'#')
        .count();
    parser.pos += hashes;
    if parser.bytes.get(parser.pos) != Some(&b'"') {
        return None;
    }
    parser.pos += 1;
    let start = parser.pos;
    while parser.pos < parser.bytes.len() {
        if is_raw_closing(parser.bytes, parser.pos, hashes) {
            let text = String::from_utf8(parser.bytes[start..parser.pos].to_vec()).ok()?;
            parser.pos += 1 + hashes;
            return Some(text);
        }
        parser.pos += 1;
    }
    None
}

fn is_raw_closing(bytes: &[u8], pos: usize, hashes: usize) -> bool {
    bytes.get(pos) == Some(&b'"')
        && bytes
            .get(pos + 1..pos + 1 + hashes)
            .is_some_and(|slice| slice.iter().all(|&b| b == b'#'))
}
