//! Finds function and closure bodies in a token stream and counts decisions.
//!
//! Macro invocations and attributes are opaque, except `proptest!`.

use std::collections::BTreeMap;

use super::super::lex::{Kind, Token};

const KEYWORDS: [&str; 22] = [
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "if", "impl", "in", "let",
    "loop", "match", "move", "mut", "ref", "return", "static", "unsafe", "where", "while",
];

pub(super) struct Body<'a> {
    pub(super) name: Option<&'a str>,
    pub(super) line: u32,
    /// First token inside the body.
    pub(super) start: usize,
    /// Token after the body.
    pub(super) end: usize,
    /// A `#[test]` function or a `proptest!` property.
    pub(super) entry: bool,
}

pub(super) struct Bodies<'a> {
    pub(super) tokens: &'a [Token<'a>],
    pub(super) close: &'a [usize],
    pub(super) list: Vec<Body<'a>>,
    /// Start of each function or closure to the token after it.
    nested: BTreeMap<usize, usize>,
}

/// The line of the first construct that does not parse.
type Parsed<T> = Result<T, u32>;

#[derive(Default)]
struct Cursor {
    properties: usize,
    test: bool,
}

impl<'a> Bodies<'a> {
    pub(super) fn find(tokens: &'a [Token<'a>], close: &'a [usize]) -> Parsed<Bodies<'a>> {
        let mut found = Bodies {
            tokens,
            close,
            list: Vec::new(),
            nested: BTreeMap::new(),
        };
        let mut cursor = Cursor::default();
        let mut at = 0;
        while at < tokens.len() {
            at = found.step(at, &mut cursor)?;
        }
        Ok(found)
    }

    fn step(&mut self, at: usize, cursor: &mut Cursor) -> Parsed<usize> {
        if let Some(end) = self.attribute(at) {
            cursor.test |= self.is(end - 2, "test");
            return Ok(end);
        }
        if let Some((open, property)) = self.invocation(at) {
            return Ok(self.enter(open, property, cursor));
        }
        if self.tokens[at].is("fn") && self.kind(at + 1) == Some(Kind::Ident) {
            self.function(at, cursor.test || at < cursor.properties)?;
            cursor.test = false;
        } else if self.starts_closure(at) {
            self.closure(at)?;
        }
        Ok(at + 1)
    }

    fn enter(&self, open: usize, property: bool, cursor: &mut Cursor) -> usize {
        if !property {
            return self.close[open] + 1;
        }
        cursor.properties = self.close[open];
        open + 1
    }

    fn kind(&self, at: usize) -> Option<Kind> {
        self.tokens.get(at).map(|t| t.kind)
    }

    fn is(&self, at: usize, text: &str) -> bool {
        self.tokens.get(at).is_some_and(|t| t.is(text))
    }

    fn line(&self, at: usize) -> u32 {
        self.tokens[at.min(self.tokens.len() - 1)].line
    }

    /// The token after the attribute that starts at `at`.
    fn attribute(&self, at: usize) -> Option<usize> {
        let open = at + 1 + usize::from(self.is(at + 1, "!"));
        (self.is(at, "#") && self.is(open, "[")).then(|| self.close[open] + 1)
    }

    /// The group of a macro invocation at `at`, and whether it is `proptest!`.
    fn invocation(&self, at: usize) -> Option<(usize, bool)> {
        let name = self.tokens.get(at)?;
        if name.kind != Kind::Ident || KEYWORDS.contains(&name.text) || !self.is(at + 1, "!") {
            return None;
        }
        let open = at + 2 + usize::from(name.text == "macro_rules");
        let group = self.is(open, "(") || self.is(open, "[") || self.is(open, "{");
        group.then(|| (open, name.text == "proptest"))
    }

    fn function(&mut self, at: usize, entry: bool) -> Parsed<()> {
        let line = self.line(at);
        let open = self.signature_end(at + 2).ok_or(line)?;
        let end = self.close[open] + 1;
        self.nested.insert(at, end);
        if self.is(open, "{") {
            self.list.push(Body {
                name: Some(self.tokens[at + 1].text),
                line,
                start: open + 1,
                end: end - 1,
                entry,
            });
        }
        Ok(())
    }

    /// The `{` of the body or the `;` of a declaration.
    fn signature_end(&self, from: usize) -> Option<usize> {
        let mut angles = 0i32;
        self.siblings(from).find(|&at| {
            let arrow = self.is(at, ">") && self.is(at - 1, "-") && self.tokens[at - 1].joint;
            angles += i32::from(self.is(at, "<"));
            angles -= i32::from(self.is(at, ">") && !arrow);
            angles <= 0 && (self.is(at, "{") || self.is(at, ";"))
        })
    }

    /// Whether the token before `at` ends an expression.
    fn after_expression(&self, at: usize) -> bool {
        let Some(previous) = at.checked_sub(1).map(|i| &self.tokens[i]) else {
            return false;
        };
        match previous.kind {
            Kind::Ident => !KEYWORDS.contains(&previous.text) || previous.text == "await",
            Kind::Number | Kind::Str | Kind::Char => true,
            _ => matches!(previous.text, ")" | "]" | "}" | "?"),
        }
    }

    fn starts_closure(&self, at: usize) -> bool {
        let second = at > 0 && self.is(at - 1, "|") && self.tokens[at - 1].joint;
        self.is(at, "|") && !second && !self.after_expression(at)
    }

    /// Records a closure; a leading `|` of an or-pattern is not one.
    fn closure(&mut self, at: usize) -> Parsed<()> {
        let line = self.line(at);
        let Some(pipe) = self.seek(at + 1, &["|"]) else {
            return Ok(());
        };
        let mut start = pipe + 1;
        if self.is(start, "-") && self.is(start + 1, ">") {
            start = self.seek(start + 2, &["{"]).ok_or(line)?;
        }
        let end = self.expression_end(start);
        if end == start {
            return Ok(());
        }
        if self.is(end, "=") && self.is(end + 1, ">") {
            return Ok(());
        }
        let block = self.is(start, "{") && self.close[start] + 1 == end;
        self.nested.insert(at, end);
        self.list.push(Body {
            name: None,
            line,
            start: start + usize::from(block),
            end: end - usize::from(block),
            entry: false,
        });
        Ok(())
    }

    /// The first of `wanted` at this depth before the enclosing group ends.
    fn seek(&self, from: usize, wanted: &[&str]) -> Option<usize> {
        let found = |at: usize| wanted.iter().any(|w| self.is(at, w));
        let stop = self.level(from).find(|&at| found(at) || self.is(at, ";"));
        stop.filter(|&at| found(at))
    }

    fn closes(&self, at: usize) -> bool {
        self.is(at, ")") || self.is(at, "]") || self.is(at, "}")
    }

    /// The position of each token or group from `from` on.
    fn siblings(&self, from: usize) -> impl Iterator<Item = usize> + '_ {
        let inside = |at: &usize| *at < self.tokens.len();
        std::iter::successors(Some(from).filter(inside), move |&at| {
            Some(self.close[at] + 1).filter(inside)
        })
    }

    /// The siblings before the enclosing group closes.
    fn level(&self, from: usize) -> impl Iterator<Item = usize> + '_ {
        self.siblings(from).take_while(|&at| !self.closes(at))
    }

    fn is_arrow(&self, at: usize) -> bool {
        self.is(at, "=") && self.tokens[at].joint && self.is(at + 1, ">")
    }

    fn expression_end(&self, from: usize) -> usize {
        let mut angles = 0u32;
        let end = self.siblings(from).find(|&at| {
            let turbofish = self.is(at, "<") && at > 0 && self.is(at - 1, ":");
            angles += u32::from(turbofish || (angles > 0 && self.is(at, "<")));
            let stop = self.closes(at) || self.ends_expression(at, angles);
            angles = angles.saturating_sub(u32::from(!stop && self.is(at, ">")));
            stop
        });
        end.unwrap_or(self.tokens.len())
    }

    fn ends_expression(&self, at: usize, angles: u32) -> bool {
        let arm = self.is(at, "=") && self.tokens[at].joint && self.is(at + 1, ">");
        let separator = angles == 0 && self.is(at, ",");
        arm || separator || self.is(at, ";")
    }

    /// One plus the decisions of the body, nested bodies excluded.
    pub(super) fn score(&self, body: &Body<'_>) -> Parsed<u32> {
        let mut score = 1;
        let mut at = body.start;
        while at < body.end {
            at = self.count(at, &mut score)?;
        }
        Ok(score)
    }

    /// Adds the decisions at `at` and returns the next position.
    fn count(&self, at: usize, score: &mut u32) -> Parsed<usize> {
        if let Some(&end) = self.nested.get(&at) {
            return Ok(end);
        }
        if let Some(end) = self.attribute(at) {
            return Ok(end);
        }
        if let Some((open, false)) = self.invocation(at) {
            return Ok(self.close[open] + 1);
        }
        *score += self.decisions(at)?;
        Ok(at + 1)
    }

    fn decisions(&self, at: usize) -> Parsed<u32> {
        let token = &self.tokens[at];
        match (token.kind, token.text) {
            (Kind::Ident, "if") => self.branch(at),
            (Kind::Ident, "while" | "loop") => self.block_after(at).map(|_| 1),
            (Kind::Ident, "for") => Ok(u32::from(self.is_loop(at))),
            (Kind::Ident, "match") => self.arms(at),
            (Kind::Punct, "?") => Ok(u32::from(self.after_expression(at))),
            (Kind::Punct, "&" | "|") => Ok(u32::from(self.is_lazy(at))),
            _ => Ok(0),
        }
    }

    fn is_lazy(&self, at: usize) -> bool {
        let token = &self.tokens[at];
        token.joint && self.is(at + 1, token.text) && self.after_expression(at)
    }

    /// An `if` expression counts; a match guard reaches `=>` before a block.
    fn branch(&self, at: usize) -> Parsed<u32> {
        let found = self
            .level(at + 1)
            .find(|&next| self.is(next, "{") || self.is_arrow(next));
        found
            .map(|next| u32::from(self.is(next, "{")))
            .ok_or_else(|| self.line(at))
    }

    /// The block of a `while`, `loop` or `match`.
    fn block_after(&self, at: usize) -> Parsed<usize> {
        let block = self.level(at + 1).find(|&next| {
            let inner = self.is(next - 1, "unsafe") || next == at + 1;
            self.is(next, "{") && !(inner && self.is(self.close[next] + 1, "{"))
        });
        block.ok_or_else(|| self.line(at))
    }

    /// A `for` loop has `in` at its depth; `impl ... for` and `for<'a>` do not.
    fn is_loop(&self, at: usize) -> bool {
        if self.is(at + 1, "<") {
            return false;
        }
        let decisive = self.level(at + 1).find(|&next| {
            let brace = self.is(next, "{") && !self.is(self.close[next] + 1, "in");
            brace || self.is(next, "in") || self.is(next, ";")
        });
        decisive.is_some_and(|next| self.is(next, "in"))
    }

    /// Match arms after the first; each arm has one `=>` at the block depth.
    fn arms(&self, at: usize) -> Parsed<u32> {
        let open = self.block_after(at)?;
        let mut arms = 0u32;
        let mut next = open + 1;
        while next < self.close[open] {
            let arrow = self.is(next, "=") && self.tokens[next].joint && self.is(next + 1, ">");
            arms += u32::from(arrow);
            next = self.close[next] + 1;
        }
        Ok(arms.saturating_sub(1))
    }
}
