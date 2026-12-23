//! Rust lexer shared by the floor and manifest scans.

/// Class of one token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// Identifier or keyword. A raw identifier keeps its `r#` prefix.
    Ident,
    /// Lifetime or loop label.
    Lifetime,
    /// Numeric literal.
    Number,
    /// String, raw-string, byte-string or C-string literal, quotes included.
    Str,
    /// Character or byte literal.
    Char,
    /// One punctuation character.
    Punct,
    /// Line or block comment, delimiters included.
    Comment {
        /// Whether the comment is a doc comment.
        doc: bool,
    },
}

/// One token of a Rust source file.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Token<'a> {
    pub(crate) kind: Kind,
    pub(crate) text: &'a str,
    /// One-based line of the first character.
    pub(crate) line: u32,
    /// Whether the next character follows without white space.
    pub(crate) joint: bool,
}

impl Token<'_> {
    pub(crate) fn is(&self, text: &str) -> bool {
        matches!(self.kind, Kind::Ident | Kind::Punct) && self.text == text
    }

    pub(crate) fn is_comment(&self) -> bool {
        matches!(self.kind, Kind::Comment { .. })
    }
}

/// A literal or comment without its end.
#[derive(Debug)]
pub(crate) struct LexError {
    pub(crate) line: u32,
}

/// Lexes a source file into all of its tokens, comments included.
pub(crate) fn lex(source: &str) -> Result<Vec<Token<'_>>, LexError> {
    let mut tokens = Vec::new();
    let mut at = 0;
    let mut line = 1;
    while let Some(first) = source[at..].chars().next() {
        let rest = &source[at..];
        if first.is_whitespace() {
            line += u32::from(first == '\n');
            at += first.len_utf8();
            continue;
        }
        let (kind, len) = scan(rest, first).ok_or(LexError { line })?;
        let text = &rest[..len];
        at += len;
        let joint = source[at..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace());
        tokens.push(Token {
            kind,
            text,
            line,
            joint,
        });
        line += newlines(text);
    }
    Ok(tokens)
}

/// The stream without comments and without string literals.
pub(crate) fn stripped<'a>(tokens: &[Token<'a>]) -> Vec<Token<'a>> {
    let keep = |token: &&Token<'a>| !token.is_comment() && token.kind != Kind::Str;
    tokens.iter().filter(keep).copied().collect()
}

/// The stream without comments; string literals keep their contents.
pub(crate) fn literal<'a>(tokens: &[Token<'a>]) -> Vec<Token<'a>> {
    tokens
        .iter()
        .filter(|token| !token.is_comment())
        .copied()
        .collect()
}

/// The maximal runs of ASCII letters, digits and `_` in a literal or token.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
}

fn newlines(text: &str) -> u32 {
    u32::try_from(text.matches('\n').count()).unwrap_or(u32::MAX)
}

/// A recognized literal; the length is `None` when it does not end.
type Prefixed = (Kind, Option<usize>);

fn scan(rest: &str, first: char) -> Option<(Kind, usize)> {
    if rest.starts_with("//") {
        return Some(line_comment(rest));
    }
    if rest.starts_with("/*") {
        let len = block_comment(rest)?;
        return Some((
            Kind::Comment {
                doc: block_doc(rest, len),
            },
            len,
        ));
    }
    match prefixed_literal(rest) {
        Some((kind, len)) => len.map(|len| (kind, len)),
        None => plain(rest, first),
    }
}

fn plain(rest: &str, first: char) -> Option<(Kind, usize)> {
    match first {
        '"' => quoted(rest, 0, '"').map(|len| (Kind::Str, len)),
        '\'' => char_or_lifetime(rest),
        c if c.is_ascii_digit() => Some((Kind::Number, number(rest))),
        c if c.is_alphabetic() || c == '_' => Some((Kind::Ident, ident(rest))),
        c => Some((Kind::Punct, c.len_utf8())),
    }
}

fn line_comment(rest: &str) -> (Kind, usize) {
    let len = rest.find('\n').unwrap_or(rest.len());
    let outer = rest.starts_with("///") && !rest.starts_with("////");
    let doc = outer || rest.starts_with("//!");
    (Kind::Comment { doc }, len)
}

fn block_doc(rest: &str, len: usize) -> bool {
    let outer = rest.starts_with("/**") && !rest.starts_with("/***") && len > 4;
    outer || rest.starts_with("/*!")
}

/// `b"…"`, `c"…"`, `br#"…"#`, `r"…"`, `b'…'` and `r#ident`.
fn prefixed_literal(rest: &str) -> Option<Prefixed> {
    let prefix = ident(rest);
    let after = &rest[prefix..];
    match &rest[..prefix] {
        "b" | "c" if after.starts_with('"') => Some((Kind::Str, quoted(rest, prefix, '"'))),
        "b" if after.starts_with('\'') => Some((Kind::Char, quoted(rest, prefix, '\''))),
        "r" | "br" | "cr" => raw(rest, prefix),
        _ => None,
    }
}

fn raw(rest: &str, prefix: usize) -> Option<Prefixed> {
    let after = &rest[prefix..];
    let hashes = after.len() - after.trim_start_matches('#').len();
    let body = &after[hashes..];
    if let Some(body) = body.strip_prefix('"') {
        let close = format!("\"{}", "#".repeat(hashes));
        let end = body.find(&close);
        return Some((
            Kind::Str,
            end.map(|end| prefix + hashes + 1 + end + close.len()),
        ));
    }
    let raw_ident = prefix == 1 && hashes == 1 && ident(body) > 0;
    raw_ident.then(|| (Kind::Ident, Some(2 + ident(body))))
}

fn block_comment(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut depth = 0u32;
    let mut at = 0;
    while at + 1 < bytes.len() {
        let step = match &bytes[at..at + 2] {
            b"/*" => 1,
            b"*/" => -1,
            _ => 0,
        };
        depth = depth.checked_add_signed(step)?;
        at += if step == 0 { 1 } else { 2 };
        if depth == 0 {
            return Some(at);
        }
    }
    None
}

/// Length of a quoted literal whose opening quote is at `open`.
fn quoted(rest: &str, open: usize, quote: char) -> Option<usize> {
    let mut chars = rest[open + 1..].char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == quote {
            return Some(open + 1 + at + 1);
        }
    }
    None
}

fn char_or_lifetime(rest: &str) -> Option<(Kind, usize)> {
    let mut chars = rest[1..].chars();
    let first = chars.next()?;
    let closed = chars.next() == Some('\'');
    if first != '\\' && !closed && (first.is_alphanumeric() || first == '_') {
        return Some((Kind::Lifetime, 1 + ident(&rest[1..])));
    }
    quoted(rest, 0, '\'').map(|len| (Kind::Char, len))
}

fn ident(rest: &str) -> usize {
    rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len())
}

/// A number, with its fraction and signed exponent.
fn number(rest: &str) -> usize {
    let mut len = ident(rest);
    let fraction = rest[len..].strip_prefix('.');
    if fraction.is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_digit())) {
        len += 1 + ident(&rest[len + 1..]);
    }
    let exponent = !rest.starts_with("0x") && rest[..len].ends_with(['e', 'E']);
    if exponent && rest[len..].starts_with(['+', '-']) {
        len += 1 + ident(&rest[len + 1..]);
    }
    len
}
