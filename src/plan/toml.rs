//! Zero-copy TOML 1.1 parser storing compact node trees in reusable caller arenas.

mod strings;

use std::ops::Range;

use crate::error::CrabinaryError;

const NONE: u32 = u32::MAX;
const MAX_FLOAT_BYTES: usize = 256;

/// Byte range `[start, end)` within the TOML source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TomlSpan {
    /// Inclusive starting byte offset.
    pub start: u32,
    /// Exclusive ending byte offset.
    pub end: u32,
}

impl TomlSpan {
    /// Converts this span to a `usize` range for slicing.
    #[must_use]
    pub const fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    /// Returns the byte length of this span.
    #[must_use]
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start) as usize
    }

    /// Returns `true` when the span is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

/// Resource limits enforced while parsing untrusted TOML input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TomlLimits {
    /// Maximum accepted source byte length.
    pub max_bytes: usize,
    /// Maximum nested array and inline-table depth.
    pub max_depth: usize,
    /// Maximum total nodes across tables, arrays, and scalars.
    pub max_nodes: usize,
    /// Maximum segments in a dotted key (`a.b.c`).
    pub max_key_parts: usize,
}

impl TomlLimits {
    /// Limits sized for Cargo manifests, lockfiles, and configuration files.
    pub const CARGO: Self = Self {
        max_bytes: 64 << 20,
        max_depth: 64,
        max_nodes: 4 << 20,
        max_key_parts: 64,
    };
}

/// Discriminant of a parsed TOML value or container node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TomlValueKind {
    /// Standard `[table]`, dotted table, root table, or `[[array]]` table element.
    Table,
    /// Array literal `[ ... ]` or `[[array_of_tables]]`.
    Array,
    /// Inline table `{ ... }`.
    InlineTable,
    /// Basic, literal, or multiline string.
    String,
    /// Signed 64-bit integer.
    Integer,
    /// IEEE 754 `f64` floating-point number.
    Float,
    /// Boolean `true` or `false`.
    Bool,
    /// Offset date-time, local date-time, local date, or local time.
    Datetime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Implicit,
    Header,
    Dotted,
    Inline,
    Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextRef {
    Source { start: u32, len: u32 },
    Arena { start: u32, len: u32 },
}

impl TextRef {
    const EMPTY: Self = Self::Source { start: 0, len: 0 };

    fn resolve<'a>(self, src: &'a str, key_buf: &'a str) -> &'a str {
        let (text, start, len) = match self {
            Self::Source { start, len } => (src, start as usize, len as usize),
            Self::Arena { start, len } => (key_buf, start as usize, len as usize),
        };
        text.get(start..start.saturating_add(len)).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrEncoding {
    None,
    Raw,
    BasicSingleEscaped,
    BasicMultiEscaped,
    LiteralMultiNorm,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    kind: TomlValueKind,
    origin: Origin,
    parent: u32,
    key: TextRef,
    key_span: TomlSpan,
    span: TomlSpan,
    payload: u64,
    str_encoding: StrEncoding,
    first_child: u32,
    last_child: u32,
    child_count: u32,
    next_sibling: u32,
}

#[derive(Clone, Copy, Debug)]
struct KeyPart {
    text: TextRef,
    span: TomlSpan,
}

#[derive(Clone, Copy)]
struct NodeSpec {
    kind: TomlValueKind,
    origin: Origin,
    parent: u32,
    key: KeyPart,
    span: TomlSpan,
    payload: u64,
    str_encoding: StrEncoding,
}

/// Reusable storage backing [`TomlDoc`] without allocating per-document heap buffers on reuse.
#[derive(Clone, Debug, Default)]
pub struct TomlArena {
    nodes: Vec<Node>,
    index: Vec<u32>,
    key_buf: String,
    key_parts: Vec<KeyPart>,
}

impl TomlArena {
    /// Creates an empty reusable TOML arena.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn clear(&mut self) {
        self.nodes.clear();
        self.index.clear();
        self.key_buf.clear();
        self.key_parts.clear();
    }

    fn order<'a>(&'a self, src: &'a str, id: u32) -> Option<(u32, usize, &'a str)> {
        let node = self.nodes.get(id as usize)?;
        let key = node.key.resolve(src, &self.key_buf);
        Some((node.parent, key.len(), key))
    }

    fn sort_new_run(&mut self, src: &str) -> Option<()> {
        let end = self.index.len();
        let start = end & end.checked_sub(1)?;
        let nodes = &self.nodes;
        let key_buf = &self.key_buf;
        let run = self.index.get_mut(start..)?;
        run.sort_unstable_by_key(|&id| {
            let node = nodes.get(id as usize)?;
            let key = node.key.resolve(src, key_buf);
            Some((node.parent, key.len(), key))
        });
        Some(())
    }

    fn child(&self, src: &str, parent: u32, key: &str) -> Option<u32> {
        let wanted = Some((parent, key.len(), key));
        let mut end = self.index.len();
        while end != 0 {
            let start = end & (end - 1);
            let run = self.index.get(start..end)?;
            let slot = run.binary_search_by_key(&wanted, |&id| self.order(src, id));
            if let Ok(pos) = slot {
                return run.get(pos).copied();
            }
            end = start;
        }
        None
    }
}

/// Zero-copy parsed TOML 1.1 document borrowing source text and caller arena storage.
#[derive(Clone, Copy, Debug)]
pub struct TomlDoc<'a> {
    src: &'a str,
    arena: &'a TomlArena,
}

impl<'a> TomlDoc<'a> {
    /// Parses `src` as TOML 1.1 under `limits`, reusing all heap capacity in `out`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] on any syntax, datetime, redefinition, or resource-limit violation.
    pub fn parse_into(
        src: &'a str,
        limits: TomlLimits,
        out: &'a mut TomlArena,
    ) -> Result<Self, CrabinaryError> {
        let max_bytes = limits.max_bytes.min(u32::MAX as usize);
        if src.len() > max_bytes {
            return Err(toml_err(
                src,
                0,
                &format!("input length {} exceeds limit {}", src.len(), max_bytes),
            ));
        }
        if limits.max_nodes == 0 {
            return Err(toml_err(src, 0, "node limit is zero"));
        }
        out.clear();
        out.nodes.push(Node {
            kind: TomlValueKind::Table,
            origin: Origin::Header,
            parent: NONE,
            key: TextRef::EMPTY,
            key_span: TomlSpan { start: 0, end: 0 },
            span: TomlSpan {
                start: 0,
                end: narrow_u32(src.len()),
            },
            payload: 0,
            str_encoding: StrEncoding::None,
            first_child: NONE,
            last_child: NONE,
            child_count: 0,
            next_sibling: NONE,
        });
        let mut parser = Parser {
            src,
            arena: out,
            at: 0,
            max_depth: limits.max_depth,
            max_nodes: limits.max_nodes.min(NONE as usize),
            max_key_parts: limits.max_key_parts.max(1),
        };
        parser.parse_document()?;
        Ok(Self { src, arena: out })
    }

    /// Returns the original TOML source text.
    #[must_use]
    pub const fn source(&self) -> &'a str {
        self.src
    }

    /// Returns the root table node.
    #[must_use]
    pub const fn root(&self) -> TomlNode<'a> {
        TomlNode { doc: *self, id: 0 }
    }

    /// Returns the total number of parsed nodes including the root table.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.arena.nodes.len()
    }

    /// Looks up a string at `path`, borrowing `src` directly when unescaped and using `scratch` only on escapes.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] if a node on `path` is not a table or target is not a string.
    pub fn get_str<'s>(
        &self,
        path: &[&str],
        scratch: &'s mut String,
    ) -> Result<Option<&'s str>, CrabinaryError>
    where
        'a: 's,
    {
        let mut current = self.root();
        for segment in path {
            let Some(next) = current.get(segment) else {
                if !current.is_table() {
                    return Err(toml_err(
                        self.src,
                        current.span().range().start,
                        "expected TOML table",
                    ));
                }
                return Ok(None);
            };
            current = next;
        }
        current.as_str(scratch).map(Some)
    }
}

/// Borrowed handle to one node inside a [`TomlDoc`].
#[derive(Clone, Copy, Debug)]
pub struct TomlNode<'a> {
    doc: TomlDoc<'a>,
    id: u32,
}

impl<'a> TomlNode<'a> {
    fn row(self) -> Option<&'a Node> {
        self.doc.arena.nodes.get(self.id as usize)
    }

    /// Returns this node's TOML value kind.
    #[must_use]
    pub fn kind(self) -> TomlValueKind {
        self.row().map_or(TomlValueKind::Table, |n| n.kind)
    }

    /// Returns this node's decoded key, or `""` for root and array elements.
    #[must_use]
    pub fn key(self) -> &'a str {
        self.row().map_or("", |node| {
            node.key.resolve(self.doc.src, &self.doc.arena.key_buf)
        })
    }

    /// Returns this node's byte span in the source text.
    #[must_use]
    pub fn span(self) -> TomlSpan {
        self.row().map_or(TomlSpan { start: 0, end: 0 }, |n| n.span)
    }

    /// Returns this node's key byte span in the source text.
    #[must_use]
    pub fn key_span(self) -> TomlSpan {
        self.row()
            .map_or(TomlSpan { start: 0, end: 0 }, |n| n.key_span)
    }

    /// Returns the 1-based line number where this node starts.
    #[must_use]
    pub fn line(self) -> usize {
        line_col(self.doc.src, self.span().start as usize).0
    }

    /// Returns the child entry named `key` when this node is a table or inline table.
    #[must_use]
    pub fn get(self, key: &str) -> Option<Self> {
        if !self.is_table() {
            return None;
        }
        self.doc
            .arena
            .child(self.doc.src, self.id, key)
            .map(|id| Self { doc: self.doc, id })
    }

    /// Iterates over this table's entries or this array's elements in source order.
    #[must_use]
    pub fn children(self) -> TomlChildren<'a> {
        let next = self.row().map_or(NONE, |n| n.first_child);
        TomlChildren {
            doc: self.doc,
            next,
        }
    }

    /// Returns the number of child entries or elements.
    #[must_use]
    pub fn len(self) -> usize {
        self.row().map_or(0, |n| n.child_count as usize)
    }

    /// Returns `true` when this node has no children.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Returns `true` when this node is a table or inline table.
    #[must_use]
    pub fn is_table(self) -> bool {
        matches!(
            self.kind(),
            TomlValueKind::Table | TomlValueKind::InlineTable
        )
    }

    /// Returns `true` when this node is an array.
    #[must_use]
    pub fn is_array(self) -> bool {
        self.kind() == TomlValueKind::Array
    }

    /// Returns the raw source slice covered by this node.
    #[must_use]
    pub fn as_raw_slice(self) -> &'a str {
        self.doc.src.get(self.span().range()).unwrap_or("")
    }

    /// Extracts a string value, borrowing `src` directly when unescaped and using `scratch` otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] if this node is not a string.
    pub fn as_str<'s>(self, scratch: &'s mut String) -> Result<&'s str, CrabinaryError>
    where
        'a: 's,
    {
        let Some(node) = self.row() else {
            return Err(toml_err(self.doc.src, 0, "missing TOML node"));
        };
        if node.kind != TomlValueKind::String {
            return Err(toml_err(
                self.doc.src,
                node.span.start as usize,
                "expected TOML string",
            ));
        }
        let start = usize::try_from(node.payload >> 32).unwrap_or(usize::MAX);
        let end = usize::try_from(node.payload & u64::from(u32::MAX)).unwrap_or(usize::MAX);
        let slice = self.doc.src.get(start..end).unwrap_or("");
        match node.str_encoding {
            StrEncoding::Raw => Ok(slice),
            StrEncoding::BasicSingleEscaped | StrEncoding::BasicMultiEscaped => {
                scratch.clear();
                strings::decode_basic_escapes(slice, scratch)?;
                Ok(scratch.as_str())
            }
            StrEncoding::LiteralMultiNorm => {
                scratch.clear();
                strings::normalize_crlf_into(slice, scratch);
                Ok(scratch.as_str())
            }
            StrEncoding::None => Ok(""),
        }
    }

    /// Returns the integer value if this node is [`TomlValueKind::Integer`].
    #[must_use]
    pub fn as_i64(self) -> Option<i64> {
        let node = self.row()?;
        (node.kind == TomlValueKind::Integer)
            .then(|| i64::from_ne_bytes(node.payload.to_ne_bytes()))
    }

    /// Returns the float value if this node is [`TomlValueKind::Float`].
    #[must_use]
    pub fn as_f64(self) -> Option<f64> {
        let node = self.row()?;
        (node.kind == TomlValueKind::Float).then(|| f64::from_bits(node.payload))
    }

    /// Returns the boolean value if this node is [`TomlValueKind::Bool`].
    #[must_use]
    pub fn as_bool(self) -> Option<bool> {
        let node = self.row()?;
        (node.kind == TomlValueKind::Bool).then_some(node.payload != 0)
    }
}

/// Iterator over direct child nodes of a TOML table or array.
#[derive(Clone, Debug)]
pub struct TomlChildren<'a> {
    doc: TomlDoc<'a>,
    next: u32,
}

impl<'a> Iterator for TomlChildren<'a> {
    type Item = TomlNode<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == NONE {
            return None;
        }
        let id = self.next;
        self.next = self
            .doc
            .arena
            .nodes
            .get(id as usize)
            .map_or(NONE, |n| n.next_sibling);
        Some(TomlNode { doc: self.doc, id })
    }
}

#[derive(Clone, Copy, Debug)]
enum Existing {
    Table(Origin),
    ArrayOfTables,
    ArrayValue,
    Scalar,
}

enum Began {
    Done,
    Opened(u32),
}

#[derive(Clone, Copy)]
enum Within {
    Start,
    After,
}

enum CloseAction {
    Closed,
    Comma,
    Element,
}

struct Parser<'a, 'b> {
    src: &'a str,
    arena: &'b mut TomlArena,
    at: usize,
    max_depth: usize,
    max_nodes: usize,
    max_key_parts: usize,
}

impl Parser<'_, '_> {
    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.src
            .as_bytes()
            .get(self.at.checked_add(offset)?)
            .copied()
    }

    fn char_at(&self, at: usize) -> Option<char> {
        self.src.get(at..)?.chars().next()
    }

    fn err(&self, at: usize, msg: impl AsRef<str>) -> CrabinaryError {
        toml_err(self.src, at, msg.as_ref())
    }

    fn unexpected(&self, at: usize, expected: &str) -> CrabinaryError {
        match self.char_at(at) {
            None => self.err(at, format!("unexpected end of input, expected {expected}")),
            Some(ch) => self.err(at, format!("unexpected {ch:?}, expected {expected}")),
        }
    }

    fn spaces(&mut self) {
        while let Some(b' ' | b'\t') = self.peek() {
            self.at += 1;
        }
    }

    fn newline(&mut self) -> Result<bool, CrabinaryError> {
        match self.peek() {
            Some(b'\n') => {
                self.at += 1;
                Ok(true)
            }
            Some(b'\r') if self.peek_at(1) == Some(b'\n') => {
                self.at += 2;
                Ok(true)
            }
            Some(b'\r') => Err(self.err(self.at, "bare carriage return is not allowed")),
            _ => Ok(false),
        }
    }

    fn comment(&mut self) -> Result<(), CrabinaryError> {
        if self.peek() != Some(b'#') {
            return Ok(());
        }
        self.at += 1;
        while let Some(ch) = self.char_at(self.at) {
            if ch == '\n' || (ch == '\r' && self.peek_at(1) == Some(b'\n')) {
                break;
            }
            if ch == '\r' {
                return Err(self.err(self.at, "bare carriage return in comment"));
            }
            if is_toml_control(ch) {
                return Err(self.err(self.at, format!("control character {ch:?} in comment")));
            }
            self.at += ch.len_utf8();
        }
        Ok(())
    }

    fn end_of_line(&mut self) -> Result<(), CrabinaryError> {
        self.spaces();
        self.comment()?;
        if self.peek().is_none() || self.newline()? {
            return Ok(());
        }
        Err(self.unexpected(self.at, "end of line"))
    }

    fn blanks(&mut self) -> Result<(), CrabinaryError> {
        loop {
            self.spaces();
            self.comment()?;
            if !self.newline()? {
                return Ok(());
            }
        }
    }

    fn parse_document(&mut self) -> Result<(), CrabinaryError> {
        let mut table = 0_u32;
        loop {
            self.spaces();
            match self.peek() {
                None => return Ok(()),
                Some(b'#' | b'\n' | b'\r') => self.end_of_line()?,
                Some(b'[') => table = self.parse_header()?,
                Some(_) => {
                    self.parse_keyval(table)?;
                    self.end_of_line()?;
                }
            }
        }
    }

    fn parse_header(&mut self) -> Result<u32, CrabinaryError> {
        let start = self.at;
        self.at += 1;
        let is_array = self.peek() == Some(b'[');
        if is_array {
            self.at += 1;
        }
        self.spaces();
        let key_start = self.parse_key()?;
        self.spaces();
        let closed = if is_array {
            self.peek() == Some(b']') && self.peek_at(1) == Some(b']')
        } else {
            self.peek() == Some(b']')
        };
        if !closed {
            let want = if is_array { "`]]`" } else { "`]`" };
            return Err(self.unexpected(self.at, want));
        }
        self.at += if is_array { 2 } else { 1 };
        let span = TomlSpan {
            start: narrow_u32(start),
            end: narrow_u32(self.at),
        };
        let key_len = self.arena.key_parts.len();
        let Some(&last) = self.arena.key_parts.last() else {
            return Err(self.unexpected(self.at, "a key"));
        };
        let mut parent = 0_u32;
        for idx in key_start..key_len - 1 {
            let part = self.arena.key_parts[idx];
            parent = self.descend_header(parent, part)?;
        }
        self.arena.key_parts.truncate(key_start);
        let table = if is_array {
            self.define_array_table(parent, last, span)?
        } else {
            self.define_table(parent, last, span)?
        };
        self.end_of_line()?;
        Ok(table)
    }

    fn parse_key(&mut self) -> Result<usize, CrabinaryError> {
        let base = self.arena.key_parts.len();
        let mut count = 0_usize;
        loop {
            if count >= self.max_key_parts {
                return Err(self.err(
                    self.at,
                    format!("dotted key exceeds {} parts", self.max_key_parts),
                ));
            }
            let part = self.parse_simple_key()?;
            self.arena.key_parts.push(part);
            count += 1;
            self.spaces();
            if self.peek() != Some(b'.') {
                return Ok(base);
            }
            self.at += 1;
            self.spaces();
        }
    }

    fn parse_simple_key(&mut self) -> Result<KeyPart, CrabinaryError> {
        let start = self.at;
        let text = match self.peek() {
            Some(quote @ (b'"' | b'\'')) => self.scan_string_key(quote)?,
            Some(b) if is_bare_key_byte(b) => {
                while self.peek().is_some_and(is_bare_key_byte) {
                    self.at += 1;
                }
                TextRef::Source {
                    start: narrow_u32(start),
                    len: narrow_u32(self.at - start),
                }
            }
            _ => return Err(self.unexpected(start, "a key")),
        };
        Ok(KeyPart {
            text,
            span: TomlSpan {
                start: narrow_u32(start),
                end: narrow_u32(self.at),
            },
        })
    }

    fn parse_keyval_head(&mut self, table: u32) -> Result<(u32, KeyPart), CrabinaryError> {
        let key_start = self.parse_key()?;
        self.spaces();
        if self.peek() != Some(b'=') {
            return Err(self.unexpected(self.at, "`=`"));
        }
        self.at += 1;
        self.spaces();
        let key_len = self.arena.key_parts.len();
        let Some(&last) = self.arena.key_parts.last() else {
            return Err(self.unexpected(self.at, "a key"));
        };
        let mut parent = table;
        for idx in key_start..key_len - 1 {
            let part = self.arena.key_parts[idx];
            parent = self.descend_dotted(parent, part)?;
        }
        self.arena.key_parts.truncate(key_start);
        let key_str = last.text.resolve(self.src, &self.arena.key_buf);
        if let Some(existing) = self.arena.child(self.src, parent, key_str) {
            let first = self.first_offset(existing)?;
            return Err(self.err(
                last.span.start as usize,
                format!("duplicate key `{key_str}`, first defined at byte {first}"),
            ));
        }
        Ok((parent, last))
    }

    fn first_offset(&self, id: u32) -> Result<usize, CrabinaryError> {
        let node = self.node(id)?;
        let ks = node.key_span;
        Ok(if ks.start == ks.end {
            node.span.start as usize
        } else {
            ks.start as usize
        })
    }

    fn node(&self, id: u32) -> Result<&Node, CrabinaryError> {
        self.arena
            .nodes
            .get(id as usize)
            .ok_or_else(|| self.err(self.at, "invalid TOML node index"))
    }

    fn found(&self, parent: u32, part: KeyPart) -> Result<Option<(u32, Existing)>, CrabinaryError> {
        let key_str = part.text.resolve(self.src, &self.arena.key_buf);
        let Some(id) = self.arena.child(self.src, parent, key_str) else {
            return Ok(None);
        };
        let node = self.node(id)?;
        let existing = match node.kind {
            TomlValueKind::Table | TomlValueKind::InlineTable => Existing::Table(node.origin),
            TomlValueKind::Array => match node.origin {
                Origin::Header => Existing::ArrayOfTables,
                _ => Existing::ArrayValue,
            },
            _ => Existing::Scalar,
        };
        Ok(Some((id, existing)))
    }

    fn descend_header(&mut self, parent: u32, part: KeyPart) -> Result<u32, CrabinaryError> {
        let at = part.span.start as usize;
        match self.found(parent, part)? {
            None => self.add_node(NodeSpec {
                kind: TomlValueKind::Table,
                origin: Origin::Implicit,
                parent,
                key: part,
                span: part.span,
                payload: 0,
                str_encoding: StrEncoding::None,
            }),
            Some((id, Existing::Table(Origin::Inline) | Existing::ArrayValue)) => {
                let first = self.first_offset(id)?;
                Err(self.err(
                    at,
                    format!("cannot extend closed inline table or array from byte {first}"),
                ))
            }
            Some((id, Existing::Table(Origin::Implicit | Origin::Header | Origin::Dotted))) => {
                Ok(id)
            }
            Some((id, Existing::ArrayOfTables)) => Ok(self.node(id)?.last_child),
            Some((id, Existing::Table(Origin::Value) | Existing::Scalar)) => {
                let first = self.first_offset(id)?;
                Err(self.err(at, format!("key at byte {first} is not a table")))
            }
        }
    }

    fn descend_dotted(&mut self, parent: u32, part: KeyPart) -> Result<u32, CrabinaryError> {
        let at = part.span.start as usize;
        match self.found(parent, part)? {
            None => self.add_node(NodeSpec {
                kind: TomlValueKind::Table,
                origin: Origin::Dotted,
                parent,
                key: part,
                span: part.span,
                payload: 0,
                str_encoding: StrEncoding::None,
            }),
            Some((id, Existing::Table(Origin::Dotted))) => Ok(id),
            Some((id, Existing::Table(Origin::Implicit))) => {
                if let Some(node) = self.arena.nodes.get_mut(id as usize) {
                    node.origin = Origin::Dotted;
                }
                Ok(id)
            }
            Some((id, Existing::Table(Origin::Inline) | Existing::ArrayValue)) => {
                let first = self.first_offset(id)?;
                Err(self.err(
                    at,
                    format!("cannot extend closed inline value from byte {first}"),
                ))
            }
            Some((id, Existing::Table(Origin::Header | Origin::Value))) => {
                let first = self.first_offset(id)?;
                Err(self.err(
                    at,
                    format!("cannot reopen header table from byte {first} via dotted key"),
                ))
            }
            Some((id, Existing::Scalar | Existing::ArrayOfTables)) => {
                let first = self.first_offset(id)?;
                Err(self.err(at, format!("key at byte {first} is not a table")))
            }
        }
    }

    fn define_table(
        &mut self,
        parent: u32,
        part: KeyPart,
        span: TomlSpan,
    ) -> Result<u32, CrabinaryError> {
        let at = part.span.start as usize;
        match self.found(parent, part)? {
            None => self.add_node(NodeSpec {
                kind: TomlValueKind::Table,
                origin: Origin::Header,
                parent,
                key: part,
                span,
                payload: 0,
                str_encoding: StrEncoding::None,
            }),
            Some((id, Existing::Table(Origin::Implicit))) => {
                if let Some(node) = self.arena.nodes.get_mut(id as usize) {
                    node.origin = Origin::Header;
                    node.span = span;
                }
                Ok(id)
            }
            Some((
                id,
                Existing::Table(Origin::Inline | Origin::Dotted | Origin::Header | Origin::Value)
                | Existing::ArrayValue
                | Existing::ArrayOfTables,
            )) => {
                let first = self.first_offset(id)?;
                Err(self.err(
                    at,
                    format!("table redefined; first defined at byte {first}"),
                ))
            }
            Some((id, Existing::Scalar)) => {
                let first = self.first_offset(id)?;
                Err(self.err(at, format!("key at byte {first} is not a table")))
            }
        }
    }

    fn define_array_table(
        &mut self,
        parent: u32,
        part: KeyPart,
        span: TomlSpan,
    ) -> Result<u32, CrabinaryError> {
        let array = match self.found(parent, part)? {
            None => self.add_node(NodeSpec {
                kind: TomlValueKind::Array,
                origin: Origin::Header,
                parent,
                key: part,
                span,
                payload: 0,
                str_encoding: StrEncoding::None,
            })?,
            Some((id, Existing::ArrayOfTables)) => id,
            Some((id, _)) => {
                let first = self.first_offset(id)?;
                return Err(self.err(
                    part.span.start as usize,
                    format!("key at byte {first} is not an array of tables"),
                ));
            }
        };
        let element = KeyPart {
            text: TextRef::EMPTY,
            span: part.span,
        };
        self.add_node(NodeSpec {
            kind: TomlValueKind::Table,
            origin: Origin::Header,
            parent: array,
            key: element,
            span,
            payload: 0,
            str_encoding: StrEncoding::None,
        })
    }

    fn add_node(&mut self, spec: NodeSpec) -> Result<u32, CrabinaryError> {
        if self.arena.nodes.len() >= self.max_nodes {
            return Err(self.err(
                spec.span.start as usize,
                format!("TOML node count exceeds limit {}", self.max_nodes),
            ));
        }
        let id = narrow_u32(self.arena.nodes.len());
        self.arena.nodes.push(Node {
            kind: spec.kind,
            origin: spec.origin,
            parent: spec.parent,
            key: spec.key.text,
            key_span: spec.key.span,
            span: spec.span,
            payload: spec.payload,
            str_encoding: spec.str_encoding,
            first_child: NONE,
            last_child: NONE,
            child_count: 0,
            next_sibling: NONE,
        });
        self.link_child(spec.parent, id)?;
        Ok(id)
    }

    fn link_child(&mut self, parent: u32, id: u32) -> Result<(), CrabinaryError> {
        let p_idx = parent as usize;
        let parent_row = self.node(parent)?;
        let keyed = matches!(
            parent_row.kind,
            TomlValueKind::Table | TomlValueKind::InlineTable
        );
        let prev_last = parent_row.last_child;
        if prev_last == NONE {
            if let Some(p) = self.arena.nodes.get_mut(p_idx) {
                p.first_child = id;
            }
        } else if let Some(prev) = self.arena.nodes.get_mut(prev_last as usize) {
            prev.next_sibling = id;
        }
        if let Some(p) = self.arena.nodes.get_mut(p_idx) {
            p.last_child = id;
            p.child_count = p.child_count.saturating_add(1);
        }
        if keyed {
            self.arena.index.push(id);
            let _ = self.arena.sort_new_run(self.src);
        }
        Ok(())
    }

    fn parse_keyval(&mut self, table: u32) -> Result<(), CrabinaryError> {
        let (parent, key) = self.parse_keyval_head(table)?;
        let top = match self.begin_value(parent, key, 0)? {
            Began::Done => return Ok(()),
            Began::Opened(id) => id,
        };
        let mut depth = 1_usize;
        let mut open = top;
        let mut state = Within::Start;
        loop {
            let is_array = self.node(open)?.kind == TomlValueKind::Array;
            let (closer, want) = if is_array {
                (b']', "`,` or `]`")
            } else {
                (b'}', "`,` or `}`")
            };
            self.blanks()?;
            match self.step_container_close(&mut state, closer, want)? {
                CloseAction::Closed => {
                    if let Some(node) = self.arena.nodes.get_mut(open as usize) {
                        node.span.end = narrow_u32(self.at);
                    }
                    depth -= 1;
                    if open == top {
                        return Ok(());
                    }
                    open = self.enclosing_container(open)?;
                    state = Within::After;
                    continue;
                }
                CloseAction::Comma => continue,
                CloseAction::Element => {}
            }
            match self.step_container_child(open, is_array, depth)? {
                Began::Done => state = Within::After,
                Began::Opened(id) => {
                    depth += 1;
                    open = id;
                    state = Within::Start;
                }
            }
        }
    }

    fn step_container_close(
        &mut self,
        state: &mut Within,
        closer: u8,
        want: &str,
    ) -> Result<CloseAction, CrabinaryError> {
        match *state {
            Within::Start => {
                if self.peek() == Some(closer) {
                    self.at += 1;
                    Ok(CloseAction::Closed)
                } else {
                    Ok(CloseAction::Element)
                }
            }
            Within::After => match self.peek() {
                Some(b',') => {
                    self.at += 1;
                    *state = Within::Start;
                    Ok(CloseAction::Comma)
                }
                Some(b) if b == closer => {
                    self.at += 1;
                    Ok(CloseAction::Closed)
                }
                _ => Err(self.unexpected(self.at, want)),
            },
        }
    }

    fn step_container_child(
        &mut self,
        open: u32,
        is_array: bool,
        depth: usize,
    ) -> Result<Began, CrabinaryError> {
        if is_array {
            let here = TomlSpan {
                start: narrow_u32(self.at),
                end: narrow_u32(self.at),
            };
            self.begin_value(
                open,
                KeyPart {
                    text: TextRef::EMPTY,
                    span: here,
                },
                depth,
            )
        } else {
            let (parent, last) = self.parse_keyval_head(open)?;
            self.begin_value(parent, last, depth)
        }
    }

    fn enclosing_container(&self, id: u32) -> Result<u32, CrabinaryError> {
        let mut at = self.node(id)?.parent;
        loop {
            let node = self.node(at)?;
            if node.kind != TomlValueKind::Table || node.origin != Origin::Dotted {
                return Ok(at);
            }
            at = node.parent;
        }
    }

    fn begin_value(
        &mut self,
        parent: u32,
        key: KeyPart,
        depth: usize,
    ) -> Result<Began, CrabinaryError> {
        let start = self.at;
        if self.arena.nodes.len() >= self.max_nodes {
            return Err(self.err(
                start,
                format!("TOML node count exceeds limit {}", self.max_nodes),
            ));
        }
        if let Some(open @ (b'[' | b'{')) = self.peek() {
            if depth >= self.max_depth {
                return Err(self.err(start, format!("nesting exceeds depth {}", self.max_depth)));
            }
            let (kind, origin) = if open == b'[' {
                (TomlValueKind::Array, Origin::Value)
            } else {
                (TomlValueKind::InlineTable, Origin::Inline)
            };
            let span = TomlSpan {
                start: narrow_u32(start),
                end: narrow_u32(start),
            };
            let id = self.add_node(NodeSpec {
                kind,
                origin,
                parent,
                key,
                span,
                payload: 0,
                str_encoding: StrEncoding::None,
            })?;
            self.at += 1;
            return Ok(Began::Opened(id));
        }
        let (kind, payload, str_encoding) = self.parse_scalar(start)?;
        let span = TomlSpan {
            start: narrow_u32(start),
            end: narrow_u32(self.at),
        };
        self.add_node(NodeSpec {
            kind,
            origin: Origin::Value,
            parent,
            key,
            span,
            payload,
            str_encoding,
        })?;
        Ok(Began::Done)
    }

    fn parse_scalar(
        &mut self,
        start: usize,
    ) -> Result<(TomlValueKind, u64, StrEncoding), CrabinaryError> {
        match self.peek() {
            Some(quote @ (b'"' | b'\'')) => self.parse_string_scalar(quote),
            Some(b't') => Ok((
                TomlValueKind::Bool,
                self.eat_word("true", 1)?,
                StrEncoding::None,
            )),
            Some(b'f') => Ok((
                TomlValueKind::Bool,
                self.eat_word("false", 0)?,
                StrEncoding::None,
            )),
            Some(b'0'..=b'9') if self.looks_like_datetime() => {
                self.parse_datetime()?;
                Ok((TomlValueKind::Datetime, 0, StrEncoding::None))
            }
            Some(b'+' | b'-' | b'0'..=b'9' | b'i' | b'n') => {
                let (kind, payload) = self.parse_number()?;
                Ok((kind, payload, StrEncoding::None))
            }
            _ => Err(self.unexpected(start, "a TOML value")),
        }
    }

    fn eat_word(&mut self, word: &'static str, payload: u64) -> Result<u64, CrabinaryError> {
        for (idx, &byte) in word.as_bytes().iter().enumerate() {
            if self.peek_at(idx) != Some(byte) {
                return Err(self.unexpected(self.at + idx, word));
            }
        }
        self.at += word.len();
        Ok(payload)
    }

    fn looks_like_datetime(&self) -> bool {
        let digits = self
            .src
            .as_bytes()
            .get(self.at..)
            .map_or(0, |s| s.iter().take_while(|b| b.is_ascii_digit()).count());
        matches!(
            (digits, self.peek_at(digits)),
            (4, Some(b'-')) | (2, Some(b':'))
        )
    }

    fn two_digits(&mut self) -> Result<u8, CrabinaryError> {
        let mut val = 0_u8;
        for _ in 0..2 {
            let Some(b @ b'0'..=b'9') = self.peek() else {
                return Err(self.unexpected(self.at, "datetime digit"));
            };
            val = val * 10 + (b - b'0');
            self.at += 1;
        }
        Ok(val)
    }

    fn sep(&mut self, byte: u8) -> Result<(), CrabinaryError> {
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(self.unexpected(self.at, "datetime separator"))
        }
    }

    fn parse_datetime(&mut self) -> Result<(), CrabinaryError> {
        let start = self.at;
        let has_date = self.peek_at(4) == Some(b'-');
        let want_time = if has_date {
            self.parse_date_part(start)?;
            self.has_datetime_time_sep()
        } else {
            true
        };
        if want_time {
            self.parse_time_part(start)?;
            if has_date {
                self.parse_offset_part(start)?;
            }
        }
        Ok(())
    }

    fn parse_date_part(&mut self, start: usize) -> Result<(), CrabinaryError> {
        let year = u16::from(self.two_digits()?) * 100 + u16::from(self.two_digits()?);
        self.sep(b'-')?;
        let month = self.two_digits()?;
        self.sep(b'-')?;
        let day = self.two_digits()?;
        if month == 0 || day == 0 || day > days_in_month(year, month) {
            return Err(self.err(start, "invalid calendar date"));
        }
        Ok(())
    }

    fn has_datetime_time_sep(&mut self) -> bool {
        match self.peek() {
            Some(b'T' | b't') => {
                self.at += 1;
                true
            }
            Some(b' ')
                if self.peek_at(1).is_some_and(|b| b.is_ascii_digit())
                    && self.peek_at(2).is_some_and(|b| b.is_ascii_digit())
                    && self.peek_at(3) == Some(b':') =>
            {
                self.at += 1;
                true
            }
            _ => false,
        }
    }

    fn parse_time_part(&mut self, start: usize) -> Result<(), CrabinaryError> {
        let hour = self.two_digits()?;
        self.sep(b':')?;
        let minute = self.two_digits()?;
        let mut second = 0_u8;
        if self.peek() == Some(b':') {
            self.at += 1;
            second = self.two_digits()?;
            if self.peek() == Some(b'.') {
                self.at += 1;
                if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    return Err(self.unexpected(self.at, "fractional digit"));
                }
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.at += 1;
                }
            }
        }
        if hour > 23 || minute > 59 || second > 60 {
            return Err(self.err(start, "invalid time of day"));
        }
        Ok(())
    }

    fn parse_offset_part(&mut self, start: usize) -> Result<(), CrabinaryError> {
        match self.peek() {
            Some(b'Z' | b'z') => {
                self.at += 1;
                Ok(())
            }
            Some(b'+' | b'-') => {
                self.at += 1;
                let hours = self.two_digits()?;
                self.sep(b':')?;
                let minutes = self.two_digits()?;
                if hours > 23 || minutes > 59 {
                    return Err(self.err(start, "invalid UTC offset"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn digits_underscored(&self, start: usize, radix: u32) -> Result<usize, CrabinaryError> {
        let bytes = self.src.as_bytes();
        let is_digit = |b: u8| char::from(b).is_digit(radix);
        if !bytes.get(start).copied().is_some_and(is_digit) {
            return Err(self.unexpected(start, "a digit"));
        }
        let mut pos = start;
        while let Some(&b) = bytes.get(pos) {
            if is_digit(b) {
                pos += 1;
            } else if b == b'_' {
                if !bytes.get(pos + 1).copied().is_some_and(is_digit) {
                    return Err(self.err(pos, "`_` must stand between two digits"));
                }
                pos += 1;
            } else {
                break;
            }
        }
        Ok(pos)
    }

    fn parse_number(&mut self) -> Result<(TomlValueKind, u64), CrabinaryError> {
        let bytes = self.src.as_bytes();
        let start = self.at;
        let sign = match self.peek() {
            Some(b @ (b'+' | b'-')) => {
                self.at += 1;
                Some(b)
            }
            _ => None,
        };
        let negative = sign == Some(b'-');
        if let Some(bits) = self.try_special_float(negative) {
            return Ok((TomlValueKind::Float, bits));
        }
        if sign.is_none()
            && bytes.get(self.at) == Some(&b'0')
            && let Some(radix) = prefixed_radix(bytes.get(self.at + 1).copied())
        {
            return self.parse_prefixed_int(start, radix);
        }
        self.parse_decimal_or_float(start, negative)
    }

    fn try_special_float(&mut self, negative: bool) -> Option<u64> {
        let tail = self.src.as_bytes().get(self.at..)?;
        let sign_bit = if negative { 1_u64 << 63 } else { 0 };
        if tail.starts_with(b"inf") {
            self.at += 3;
            return Some(f64::INFINITY.to_bits() | sign_bit);
        }
        if tail.starts_with(b"nan") {
            self.at += 3;
            return Some(0x7ff8_0000_0000_0000 | sign_bit);
        }
        None
    }

    fn parse_prefixed_int(
        &mut self,
        start: usize,
        radix: u32,
    ) -> Result<(TomlValueKind, u64), CrabinaryError> {
        let digits_start = self.at + 2;
        let end = self.digits_underscored(digits_start, radix)?;
        let digits = self
            .src
            .as_bytes()
            .get(digits_start..end)
            .ok_or_else(|| self.unexpected(digits_start, "a digit"))?;
        let mut value = 0_u64;
        for &b in digits {
            if b == b'_' {
                continue;
            }
            let d = char::from(b).to_digit(radix).unwrap_or(0);
            value = value
                .checked_mul(u64::from(radix))
                .and_then(|v| v.checked_add(u64::from(d)))
                .filter(|&v| i64::try_from(v).is_ok())
                .ok_or_else(|| self.err(start, "integer out of i64 range"))?;
        }
        self.at = end;
        Ok((TomlValueKind::Integer, value))
    }

    fn parse_decimal_or_float(
        &mut self,
        start: usize,
        negative: bool,
    ) -> Result<(TomlValueKind, u64), CrabinaryError> {
        let bytes = self.src.as_bytes();
        let int_start = self.at;
        let int_end = self.digits_underscored(int_start, 10)?;
        if bytes.get(int_start) == Some(&b'0') && int_end - int_start > 1 {
            return Err(self.err(int_start, "leading zero is not allowed"));
        }
        let mut end = int_end;
        let mut is_float = false;
        if bytes.get(end) == Some(&b'.') {
            is_float = true;
            end = self.digits_underscored(end + 1, 10)?;
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            is_float = true;
            end += 1;
            if matches!(bytes.get(end), Some(b'+' | b'-')) {
                end += 1;
            }
            end = self.digits_underscored(end, 10)?;
        }
        self.at = end;
        if is_float {
            return self.parse_float_slice(start, end);
        }
        self.parse_decimal_int(start, int_start, int_end, negative)
    }

    fn parse_float_slice(
        &self,
        start: usize,
        end: usize,
    ) -> Result<(TomlValueKind, u64), CrabinaryError> {
        let slice = self
            .src
            .as_bytes()
            .get(start..end)
            .ok_or_else(|| self.err(start, "invalid float"))?;
        let mut buf = [0_u8; MAX_FLOAT_BYTES];
        let mut len = 0_usize;
        for &b in slice {
            if b == b'_' {
                continue;
            }
            let Some(slot) = buf.get_mut(len) else {
                return Err(self.err(start, "float literal exceeds 256 bytes"));
            };
            *slot = b;
            len += 1;
        }
        let text = std::str::from_utf8(buf.get(..len).unwrap_or(&[]))
            .map_err(|_| self.err(start, "invalid float UTF-8"))?;
        match text.parse::<f64>() {
            Ok(val) if val.is_finite() => Ok((TomlValueKind::Float, val.to_bits())),
            _ => Err(self.err(start, "float out of range")),
        }
    }

    fn parse_decimal_int(
        &self,
        start: usize,
        int_start: usize,
        int_end: usize,
        negative: bool,
    ) -> Result<(TomlValueKind, u64), CrabinaryError> {
        let digits = self
            .src
            .as_bytes()
            .get(int_start..int_end)
            .ok_or_else(|| self.err(start, "invalid integer"))?;
        let mut magnitude = 0_u64;
        for &b in digits {
            if b == b'_' {
                continue;
            }
            magnitude = magnitude
                .checked_mul(10)
                .and_then(|m| m.checked_add(u64::from(b - b'0')))
                .ok_or_else(|| self.err(start, "integer out of i64 range"))?;
        }
        let signed = if negative {
            0_i64.checked_sub_unsigned(magnitude)
        } else {
            i64::try_from(magnitude).ok()
        };
        let value = signed.ok_or_else(|| self.err(start, "integer out of i64 range"))?;
        Ok((
            TomlValueKind::Integer,
            u64::from_ne_bytes(value.to_ne_bytes()),
        ))
    }
}

const fn is_toml_control(ch: char) -> bool {
    (ch < ' ' && ch != '\t') || ch == '\u{7f}'
}

const fn is_bare_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

const fn prefixed_radix(b: Option<u8>) -> Option<u32> {
    match b {
        Some(b'x') => Some(16),
        Some(b'o') => Some(8),
        Some(b'b') => Some(2),
        _ => None,
    }
}

const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 0,
    }
}

fn narrow_u32(val: usize) -> u32 {
    u32::try_from(val).unwrap_or(u32::MAX)
}

fn pack_u32(hi: usize, lo: usize) -> u64 {
    (u64::from(narrow_u32(hi)) << 32) | u64::from(narrow_u32(lo))
}

pub(super) fn line_col(src: &str, at: usize) -> (usize, usize) {
    src.bytes()
        .take(at.min(src.len()))
        .fold((1_usize, 1_usize), |(line, col), byte| match byte {
            b'\n' => (line + 1, 1),
            0x80..=0xbf => (line, col),
            _ => (line, col + 1),
        })
}

fn toml_err(src: &str, at: usize, msg: &str) -> CrabinaryError {
    let (line, col) = line_col(src, at);
    CrabinaryError::InvalidInput {
        context: "toml",
        detail: format!("line {line}, column {col}: {msg}"),
    }
}

#[cfg(test)]
mod tests;
