//! Cyclomatic complexity of each function and closure body, and the shape of
//! test entries (D48).

mod bodies;

use std::collections::BTreeSet;

use super::Finding;
use super::source::{File, groups};
use crate::failure::Failure;
use bodies::{Bodies, Body};

const LIMIT: u32 = 10;

pub(super) fn check(file: &File<'_>, findings: &mut Vec<Finding>) -> Result<(), Failure> {
    let unreadable = |line: u32| {
        Failure::tool(format!(
            "{}:{line}: a function body does not parse",
            file.path
        ))
    };
    let tokens = &file.literal;
    let close = groups(tokens).map_err(unreadable)?;
    let found = Bodies::find(tokens, &close).map_err(unreadable)?;
    let tests: BTreeSet<&str> = found
        .list
        .iter()
        .filter(|body| body.entry)
        .filter_map(|body| body.name)
        .collect();
    for body in &found.list {
        let score = found.score(body).map_err(unreadable)?;
        if score >= LIMIT {
            let message = format!("cyclomatic complexity {score}, the limit is below {LIMIT}");
            findings.push(Finding::new("complexity", file.path, body.line, message));
        }
        if body.entry && !delegates(&found, body, &tests) {
            let message = "a test entry is one direct call to a non-test helper";
            findings.push(Finding::new("test-entry", file.path, body.line, message));
        }
    }
    Ok(())
}

/// Whether the body is `path(args);` without control flow in the arguments.
fn delegates(found: &Bodies<'_>, body: &Body<'_>, tests: &BTreeSet<&str>) -> bool {
    let (tokens, close) = (found.tokens, found.close);
    let Some(open) = call_open(tokens, body) else {
        return false;
    };
    let after = close[open] + 1;
    let last = after == body.end || (after + 1 == body.end && tokens[after].is(";"));
    last && !tests.contains(tokens[open - 1].text) && straight(&tokens[open + 1..close[open]])
}

/// The `(` that follows the path at the start of the body.
fn call_open(tokens: &[super::lex::Token<'_>], body: &Body<'_>) -> Option<usize> {
    let mut at = body.start;
    while at < body.end && (tokens[at].is(":") || tokens[at].kind == super::lex::Kind::Ident) {
        at += 1;
    }
    (at > body.start && at < body.end && tokens[at].is("(")).then_some(at)
}

fn straight(arguments: &[super::lex::Token<'_>]) -> bool {
    let branching = ["if", "match", "while", "for", "loop", "?", "{", "|"];
    let twice = arguments
        .windows(2)
        .any(|w| w[0].is("&") && w[0].joint && w[1].is("&"));
    !twice && !arguments.iter().any(|t| branching.iter().any(|b| t.is(b)))
}
