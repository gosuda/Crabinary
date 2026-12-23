//! Non-doc comments and the `// SAFETY:` comment of each `unsafe` block.

use std::collections::BTreeSet;

use super::Finding;
use super::exceptions::Listed;
use super::lex::{Kind, Token};
use super::source::File;

const SAFETY: &str = "// SAFETY:";

pub(super) fn check(file: &File<'_>, listed: &Listed, findings: &mut Vec<Finding>) {
    let allowed = if listed.allows_unsafe(file.path) {
        safety(file, findings)
    } else {
        BTreeSet::new()
    };
    for (at, token) in file.all.iter().enumerate() {
        if token.kind == (Kind::Comment { doc: false }) && !allowed.contains(&at) {
            let message = "non-doc comment";
            findings.push(Finding::new("comment", file.path, token.line, message));
        }
    }
}

/// Requires the comment before each block and returns the indexes of those comments.
fn safety(file: &File<'_>, findings: &mut Vec<Finding>) -> BTreeSet<usize> {
    let mut allowed = BTreeSet::new();
    let blocks = (0..file.all.len()).filter(|&at| opens_block(&file.all, at));
    for at in blocks {
        let line = file.all[at].line;
        if let Some(run) = comment_before(&file.all, at) {
            allowed.extend(run);
        } else {
            let message = "unsafe block without a `// SAFETY:` comment";
            findings.push(Finding::new("safety-comment", file.path, line, message));
        }
    }
    allowed
}

fn opens_block(tokens: &[Token<'_>], at: usize) -> bool {
    tokens[at].is("unsafe")
        && tokens[at + 1..]
            .iter()
            .find(|t| !t.is_comment())
            .is_some_and(|t| t.is("{"))
}

/// The `//` run that ends on the line of the block or on the line before it.
fn comment_before(tokens: &[Token<'_>], at: usize) -> Option<std::ops::RangeInclusive<usize>> {
    let line = tokens[at].line;
    let last = (0..at)
        .rev()
        .take_while(|&i| tokens[i].line + 1 >= line)
        .find(|&i| tokens[i].is_comment())?;
    let mut first = last;
    while !tokens[first].text.starts_with(SAFETY) {
        let previous = first.checked_sub(1)?;
        let adjacent = tokens[previous].line + 1 == tokens[first].line;
        if !adjacent || !tokens[previous].is_comment() {
            return None;
        }
        first = previous;
    }
    Some(first..=last)
}
