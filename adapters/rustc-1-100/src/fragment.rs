//! Syntax-only macro fragment boundaries for the repository checker.

use std::io::{self, BufRead, BufWriter, Read, Write};

use rustc_ast::token::NonterminalKind;
use rustc_driver::catch_fatal_errors;
use rustc_errors::DiagCtxt;
use rustc_errors::emitter::SilentEmitter;
use rustc_parse::lexer::StripTokens;
use rustc_parse::new_parser_from_source_str;
use rustc_parse::parser::{Parser, Recovery};
use rustc_session::parse::ParseSess;
use rustc_span::edition::Edition;
use rustc_span::{FileName, Symbol};

const EDITION: Edition = Edition::Edition2024;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(super::isolate_protocol_output()?);
    rustc_span::create_session_globals_then(EDITION, &[], None, || {
        while !input.fill_buf()?.is_empty() {
            let (kind, length) = read_header(&mut input)?;
            let mut bytes = vec![0; length];
            input.read_exact(&mut bytes)?;
            let source = String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            if let Ok(Some(end)) = catch_fatal_errors(|| parse(kind, source)) {
                writeln!(output, "{end}")?;
            } else {
                writeln!(output, "-")?;
            }
            output.flush()?;
        }
        Ok(())
    })
}

fn read_header(input: &mut impl BufRead) -> io::Result<(NonterminalKind, usize)> {
    let mut bytes = input.bytes();
    let mut name = [0; "expr_2021".len()];
    let mut used = 0;
    for byte in bytes.by_ref() {
        match byte? {
            b' ' => break,
            ch if ch.is_ascii_graphic() && used < name.len() => {
                name[used] = ch;
                used += 1;
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    let name = str::from_utf8(&name[..used]).map_err(|_| io::ErrorKind::InvalidData)?;
    let kind = NonterminalKind::from_symbol(Symbol::intern(name), || EDITION)
        .filter(|kind| *kind != NonterminalKind::Guard)
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut length = None;
    for byte in bytes {
        match byte? {
            b'\n' => return Ok((kind, length.ok_or(io::ErrorKind::InvalidData)?)),
            digit @ b'0'..=b'9' if length != Some(0) => {
                let next = length.unwrap_or(0) * 10 + usize::from(digit - b'0');
                if next > MAX_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                length = Some(next);
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}

fn parse(kind: NonterminalKind, source: String) -> Option<u32> {
    let session = ParseSess::with_dcx(
        DiagCtxt::new(Box::new(SilentEmitter)),
        ParseSess::new().clone_source_map(),
    );
    let mut parser = match new_parser_from_source_str(
        &session,
        FileName::Custom(String::new()),
        source,
        StripTokens::Nothing,
    ) {
        Ok(parser) => parser.recovery(Recovery::Forbidden),
        Err(errors) => {
            for error in errors {
                error.cancel();
            }
            return None;
        }
    };
    if !Parser::nonterminal_may_begin_with(kind, &parser.token) {
        return None;
    }
    if let Err(error) = parser.parse_nonterminal(kind) {
        error.cancel();
        return None;
    }
    if session.dcx().has_errors().is_some() || !session.bad_unicode_identifiers.borrow().is_empty()
    {
        return None;
    }
    let span = parser.prev_token.span;
    if span.is_dummy() {
        return (kind == NonterminalKind::Vis).then_some(0);
    }
    let file = session.source_map().lookup_byte_offset(span.hi()).sf;
    Some(file.original_relative_byte_pos(span.hi()).0)
}
