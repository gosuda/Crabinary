//! The spans and module files that only the test build compiles.

use super::lex::Token;

/// Keywords that open an item whose commas belong to its header.
const ITEM_KEYWORDS: [&str; 14] = [
    "async", "const", "enum", "extern", "fn", "impl", "let", "mod", "static", "struct", "trait",
    "type", "unsafe", "use",
];

#[derive(Default)]
pub(super) struct Marked {
    pub(super) spans: Vec<(usize, usize)>,
    pub(super) modules: Vec<String>,
    pub(super) file: bool,
}

pub(super) fn items(path: &str, tokens: &[Token<'_>], close: &[usize]) -> Marked {
    let mut marked = Marked::default();
    for at in 0..tokens.len() {
        let inner = tokens.get(at + 1).is_some_and(|t| t.is("!"));
        let open = at + 1 + usize::from(inner);
        let attribute = tokens[at].is("#") && tokens.get(open).is_some_and(|t| t.is("["));
        if !attribute || !is_cfg_test(&tokens[open + 1..close[open]]) {
            continue;
        }
        if inner {
            let scope = enclosing(tokens, close, at).map(|from| span(tokens, from, close[from]));
            marked.file |= scope.is_none();
            marked.spans.extend(scope);
            continue;
        }
        let (end, module) = item(tokens, close, close[open] + 1);
        marked.spans.push(span(tokens, at, end));
        let nested = module.map(|name| child(path, &nested(tokens, close, at, name)));
        marked.modules.extend(nested);
    }
    marked
}

fn span(tokens: &[Token<'_>], from: usize, to: usize) -> (usize, usize) {
    let address = |at: usize| tokens[at].text.as_ptr().addr();
    (address(from), address(to))
}

/// The innermost `{` whose group holds the token at `at`.
fn enclosing(tokens: &[Token<'_>], close: &[usize], at: usize) -> Option<usize> {
    (0..at)
        .rev()
        .find(|&open| tokens[open].is("{") && close[open] > at)
}

/// The path of the module `name` through the inline modules that hold `at`.
fn nested(tokens: &[Token<'_>], close: &[usize], at: usize, name: &str) -> String {
    let inline = tokens[..at]
        .windows(3)
        .enumerate()
        .filter(|(from, head)| head[0].is("mod") && head[2].is("{") && close[from + 2] > at);
    let mut path: String = inline.flat_map(|(_, head)| [head[1].text, "/"]).collect();
    path.push_str(name);
    path
}

/// Whether the attribute is `cfg(test)` or a `cfg(all(…))` that requires `test`.
fn is_cfg_test(attribute: &[Token<'_>]) -> bool {
    match attribute {
        [cfg, open, predicate @ .., end] => {
            cfg.is("cfg") && open.is("(") && end.is(")") && requires_test(predicate)
        }
        _ => false,
    }
}

fn requires_test(predicate: &[Token<'_>]) -> bool {
    match predicate {
        [test] => test.is("test"),
        [all, open, list @ .., end] if all.is("all") && open.is("(") && end.is(")") => {
            operands(list).any(requires_test)
        }
        _ => false,
    }
}

/// The comma-separated operands of a predicate list.
fn operands<'t, 'a>(list: &'t [Token<'a>]) -> impl Iterator<Item = &'t [Token<'a>]> {
    let mut depth = 0i32;
    list.split(move |token| {
        depth += i32::from(token.is("(")) - i32::from(token.is(")"));
        depth == 0 && token.is(",")
    })
}

/// Last token of the item, field, variant or arm that starts at `from`, and its
/// name if it is `mod name;`.
fn item<'a>(tokens: &[Token<'a>], close: &[usize], from: usize) -> (usize, Option<&'a str>) {
    let commas_end = !is_item(tokens, close, from);
    let mut angles = 0u32;
    let mut at = from;
    while at < tokens.len() {
        let token = &tokens[at];
        if token.is("{") {
            return (close[at], None);
        }
        if token.is(";") {
            let named = at >= 2 && tokens[at - 2].is("mod");
            return (at, named.then(|| tokens[at - 1].text));
        }
        if [")", "]", "}"].iter().any(|closer| token.is(closer)) {
            return (at - 1, None);
        }
        if commas_end && angles == 0 && token.is(",") {
            return (at, None);
        }
        angles = angle_depth(tokens, at, angles);
        at = close[at] + 1;
    }
    (tokens.len() - 1, None)
}

fn is_item(tokens: &[Token<'_>], close: &[usize], from: usize) -> bool {
    let mut at = from;
    while let Some(token) = tokens.get(at) {
        if token.is("#") || token.is("pub") {
            at += 1;
        } else if token.is("[") || token.is("(") {
            at = close[at] + 1;
        } else {
            let field = tokens.get(at + 1).is_some_and(|t| t.is(":"));
            return !field && ITEM_KEYWORDS.iter().any(|word| token.is(word));
        }
    }
    false
}

/// The generic argument depth after the token at `at`. A `<` opens generics
/// only after `::` or a type name, so that a comparison hides no comma.
fn angle_depth(tokens: &[Token<'_>], at: usize, depth: u32) -> u32 {
    let previous = at.checked_sub(1).map(|p| &tokens[p]);
    if tokens[at].is("<") {
        let generic = previous.is_some_and(|p| p.is(":") || is_type_name(p.text));
        return depth + u32::from(generic || depth > 0);
    }
    let arrow = previous.is_some_and(|p| p.joint && (p.is("-") || p.is("=")));
    depth.saturating_sub(u32::from(tokens[at].is(">") && !arrow))
}

fn is_type_name(text: &str) -> bool {
    text.starts_with(char::is_uppercase) && text.contains(char::is_lowercase)
}

fn child(path: &str, name: &str) -> String {
    let stem = path.strip_suffix(".rs").unwrap_or(path);
    let (parent, last) = stem.rsplit_once('/').unwrap_or(("", stem));
    if matches!(last, "mod" | "lib" | "main") {
        format!("{parent}/{name}")
    } else {
        format!("{stem}/{name}")
    }
}
