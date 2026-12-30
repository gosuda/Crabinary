//! The expected input set and the parsed Rust sources.

use std::collections::BTreeSet;
use std::path::Path;

use super::lex::{self, Kind, Token};
use super::test_code;
use crate::failure::{Failure, read};

const CORPUS: &str = "crates/gate/corpus";
const STAGE: &str = "crates/gate/stage";

/// The files that the scan must read.
pub(super) struct Inputs {
    /// Delivery stage number of `crates/gate/stage`.
    pub(super) stage: u32,
    /// Path and text of each Rust source outside the corpus.
    pub(super) sources: Vec<(String, String)>,
    /// Relative paths below `models/`.
    pub(super) models: Vec<String>,
    /// Relative paths below `crates/gate/measurements/`.
    pub(super) measurements: Vec<String>,
}

impl Inputs {
    pub(super) fn load(root: &Path) -> Result<Inputs, Failure> {
        let stage = stage(root)?;
        let mut sources = Vec::new();
        let rust = |path: &String| Path::new(path).extension().is_some_and(|e| e == "rs");
        for path in walk(root, "crates")?.into_iter().filter(rust) {
            let text = text(root, &path)?;
            sources.push((path, text));
        }
        Ok(Inputs {
            stage,
            sources,
            models: walk(root, "models")?,
            measurements: walk(root, "crates/gate/measurements")?,
        })
    }
}

pub(super) fn text(root: &Path, path: &str) -> Result<String, Failure> {
    let full = root.join(path);
    String::from_utf8(read(&full)?).map_err(|error| Failure::at(&full, error))
}

fn stage(root: &Path) -> Result<u32, Failure> {
    let text = text(root, STAGE)?;
    let number = text.strip_prefix('S').and_then(|n| n.parse::<u32>().ok());
    number
        .filter(|&n| n <= 10 && text == format!("S{n}"))
        .ok_or_else(|| Failure::tool(format!("{STAGE}: not a delivery stage id")))
}

/// Sorted relative paths of the files below `directory`, the corpus excluded.
fn walk(root: &Path, directory: &str) -> Result<Vec<String>, Failure> {
    let mut found = Vec::new();
    let mut pending = vec![directory.to_string()];
    while let Some(current) = pending.pop() {
        visit(root, &current, &mut pending, &mut found)?;
    }
    found.sort();
    Ok(found)
}

fn visit(
    root: &Path,
    current: &str,
    pending: &mut Vec<String>,
    found: &mut Vec<String>,
) -> Result<(), Failure> {
    let full = root.join(current);
    if current == CORPUS || !full.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(&full).map_err(|e| Failure::at(&full, e))? {
        let entry = entry.map_err(|e| Failure::at(&full, e))?;
        place(current, &entry, pending, found)?;
    }
    Ok(())
}

/// Queues a directory, records a file and rejects a symlink below `crates/`.
fn place(
    current: &str,
    entry: &std::fs::DirEntry,
    pending: &mut Vec<String>,
    found: &mut Vec<String>,
) -> Result<(), Failure> {
    let kind = entry
        .file_type()
        .map_err(|e| Failure::at(&entry.path(), e))?;
    let name = entry.file_name().to_string_lossy().into_owned();
    let path = format!("{current}/{name}");
    if kind.is_dir() {
        pending.push(path);
    } else if kind.is_file() {
        found.push(path);
    } else if kind.is_symlink() && path != CORPUS && path.starts_with("crates/") {
        return Err(Failure::tool(format!(
            "{path}: a symlink cannot be scanned"
        )));
    }
    Ok(())
}

/// One lexed Rust source file.
pub(super) struct File<'a> {
    pub(super) path: &'a str,
    pub(super) text: &'a str,
    pub(super) all: Vec<Token<'a>>,
    /// The stream without comments and string literals.
    pub(super) code: Vec<Token<'a>>,
    /// The stream without comments.
    pub(super) literal: Vec<Token<'a>>,
    /// Parallel to `code`: whether each token sits inside a standard `stringify!` invocation.
    stringify_args: Vec<bool>,
    /// Source addresses of the first and last token of each test-only element.
    test_spans: Vec<(usize, usize)>,
    whole_test: bool,
}

impl File<'_> {
    /// Whether the token is compiled only for tests.
    pub(super) fn is_test(&self, token: &Token<'_>) -> bool {
        let at = token.text.as_ptr().addr();
        self.whole_test
            || self
                .test_spans
                .iter()
                .any(|&(from, to)| (from..=to).contains(&at))
    }

    /// Whether `self.code[at]` lies inside a standard `stringify!` argument tree.
    pub(super) fn in_stringify(&self, at: usize) -> bool {
        self.stringify_args.get(at).copied().unwrap_or(false)
    }
}

/// Index of the closing delimiter of each opening one; other tokens map to themselves.
pub(super) fn groups(tokens: &[Token<'_>]) -> Result<Vec<usize>, u32> {
    let mut close: Vec<usize> = (0..tokens.len()).collect();
    let mut open = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Punct {
            continue;
        }
        match token.text {
            "(" | "[" | "{" => open.push((at, token.text)),
            ")" | "]" | "}" => {
                let (from, text) = open.pop().ok_or(token.line)?;
                pairs(text, token.text).then_some(()).ok_or(token.line)?;
                close[from] = at;
            }
            _ => {}
        }
    }
    match open.first() {
        Some(&(at, _)) => Err(tokens[at].line),
        None => Ok(close),
    }
}

fn pairs(open: &str, close: &str) -> bool {
    matches!((open, close), ("(", ")") | ("[", "]") | ("{", "}"))
}

/// Lexes every source and marks its test code.
pub(super) fn parse(sources: &[(String, String)]) -> Result<Vec<File<'_>>, Failure> {
    let mut files = Vec::new();
    let mut test_modules = BTreeSet::new();
    for (path, text) in sources {
        let failure =
            |line: u32| Failure::tool(format!("{path}:{line}: the source does not parse"));
        let all = lex::lex(text).map_err(|error| failure(error.line))?;
        let literal = lex::literal(&all);
        let close = groups(&literal).map_err(failure)?;
        let marked = test_code::items(path, &literal, &close);
        test_modules.extend(marked.modules);
        let code = lex::stripped(&all);
        let code_close = groups(&code).map_err(failure)?;
        let stringify_args = stringify_arg_mask(&code, &code_close);
        files.push(File {
            path,
            text,
            code,
            literal,
            all,
            stringify_args,
            test_spans: marked.spans,
            whole_test: marked.file || path.split('/').nth(2) == Some("tests"),
        });
    }
    for file in &mut files {
        file.whole_test |= test_modules.iter().any(|module| under(file.path, module));
    }
    Ok(files)
}

/// Whether `path` is the module file at `module` or one of its children.
fn under(path: &str, module: &str) -> bool {
    path.strip_prefix(module)
        .is_some_and(|rest| rest == ".rs" || rest.starts_with('/'))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringifyPrefix {
    Bare,
    Std,
    Other,
}

fn stringify_arg_mask(code: &[Token<'_>], close: &[usize]) -> Vec<bool> {
    let mut mask = vec![false; code.len()];
    let mut shadowed = false;
    let mut at = 0;
    while at < code.len() {
        shadowed |= defines_stringify(code, at);
        if let Some(open) = stringify_open(code, at, shadowed) {
            let end = close[open];
            mask[open + 1..end].fill(true);
            at = end + 1;
            continue;
        }
        at += 1;
    }
    mask
}

fn defines_stringify(code: &[Token<'_>], at: usize) -> bool {
    at >= 2 && code[at - 2].is("macro_rules") && code[at - 1].is("!") && code[at].is("stringify")
}

fn stringify_open(code: &[Token<'_>], at: usize, shadowed: bool) -> Option<usize> {
    let invoke = code[at].is("stringify") && code.get(at + 1).is_some_and(|t| t.is("!"));
    let open = invoke.then_some(at + 2)?;
    let delimited = code
        .get(open)
        .is_some_and(|t| t.kind == Kind::Punct && matches!(t.text, "(" | "[" | "{"));
    if !delimited {
        return None;
    }
    let prefix = stringify_prefix(code, at);
    let standard = prefix == StringifyPrefix::Std || (prefix == StringifyPrefix::Bare && !shadowed);
    standard.then_some(open)
}

fn stringify_prefix(code: &[Token<'_>], at: usize) -> StringifyPrefix {
    if at < 2 || !is_path_sep(code, at - 2) {
        return StringifyPrefix::Bare;
    }
    if is_std_stringify_root(code, at) {
        StringifyPrefix::Std
    } else {
        StringifyPrefix::Other
    }
}

fn is_std_stringify_root(code: &[Token<'_>], at: usize) -> bool {
    if at < 3 || code[at - 3].kind != Kind::Ident || !matches!(code[at - 3].text, "core" | "std") {
        return false;
    }
    if at < 5 || !is_path_sep(code, at - 5) {
        return true;
    }
    at == 5 || !continues_path(code[at - 6])
}

fn continues_path(token: Token<'_>) -> bool {
    matches!(token.kind, Kind::Ident | Kind::Number) || matches!(token.text, ")" | ">" | "]")
}

fn is_path_sep(code: &[Token<'_>], at: usize) -> bool {
    code[at].is(":") && code[at + 1].is(":")
}
