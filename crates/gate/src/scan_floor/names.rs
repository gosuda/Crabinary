//! Forbidden names, tokens, calls and lint suppression attributes.

use super::Finding;
use super::exceptions::Listed;
use super::lex::{self, Kind, Token};
use super::source::{File, groups};

const LOWERED_CASES: [&str; 3] = ["ProptestConfig", "with_cases", "PROPTEST_CASES"];
/// Files whose string literals may hold the names that the literal rules forbid.
const LITERAL_EXEMPT: [&str; 3] = [
    "crates/gate/src/scan_floor/names.rs",
    "crates/gate/src/scan_manifests/names.rs",
    "crates/gate/src/fault.rs",
];
const TABLE_FILE: &str = "grants.json";
const MAIN: &str = "crates/crabinary/src/main.rs";
const BUILD: &str = "crates/crabinary/build.rs";
const ROLE: &str = "crates/crabinary/src/role.rs";
const PLATFORM_FS: &str = "crates/platform/src/fs.rs";
const PLATFORM_FS_MODULE: &str = "crates/platform/src/fs/";
const PLATFORM_SOURCE: &str = "crates/platform/src/";
const PLATFORM_PROCESS: &str = "crates/platform/src/process.rs";
const PLATFORM_PROCESS_MODULE: &str = "crates/platform/src/process/";

pub(super) fn check(file: &File<'_>, listed: &Listed, findings: &mut Vec<Finding>) {
    lowered_cases(file, findings);
    table_literals(file, findings);
    host_primitives(file, findings);
    store_directory_lookups(file, findings);
    authority_directory_lookups(file, findings);
    process_identity_lookups(file, findings);
    unix_fs_trait_uses(file, findings);
    os_string_uses(file, findings);
    calls(file, findings);
    words(file, findings);
    attributes(file, listed, findings);
}

fn lowered_cases(file: &File<'_>, findings: &mut Vec<Finding>) {
    let exempt = LITERAL_EXEMPT.contains(&file.path);
    let searched = file.literal.iter().filter(|t| match t.kind {
        Kind::Ident => true,
        Kind::Str => !exempt,
        _ => false,
    });
    for token in searched {
        for word in lex::words(token.text).filter(|w| LOWERED_CASES.contains(w)) {
            let message = format!("\"{word}\" changes the property case count");
            findings.push(Finding::new(
                "proptest-config",
                file.path,
                token.line,
                message,
            ));
        }
    }
}

/// Only `gate` writes the grant table; two literals outside it may name it.
fn table_literals(file: &File<'_>, findings: &mut Vec<Finding>) {
    if file.path.starts_with("crates/gate/") {
        return;
    }
    let tokens = &file.literal;
    let mut used = false;
    for (at, token) in tokens.iter().enumerate() {
        let named = token.kind == Kind::Str && token.text.contains(TABLE_FILE);
        if !named || file.is_test(token) {
            continue;
        }
        if !used && exempt_literal(file.path, &tokens[..at], token.text) {
            used = true;
            continue;
        }
        let message = "only gate may name the shipped grant table";
        findings.push(Finding::new("grants-table", file.path, token.line, message));
    }
}

fn exempt_literal(path: &str, before: &[Token<'_>], literal: &str) -> bool {
    match path {
        MAIN => literal == "\"../grants.json\"" && ends_with(before, &["include_bytes", "!", "("]),
        BUILD => literal == "\"cargo:rerun-if-changed=grants.json\"",
        _ => false,
    }
}

fn ends_with(tokens: &[Token<'_>], tail: &[&str]) -> bool {
    tokens.len() >= tail.len()
        && tokens[tokens.len() - tail.len()..]
            .iter()
            .zip(tail)
            .all(|(token, text)| token.text == *text)
}

fn starts_with(tokens: &[Token<'_>], head: &[&str]) -> bool {
    tokens.len() >= head.len() && tokens.iter().zip(head).all(|(t, text)| t.is(text))
}

const HOST_PRIMITIVES: [(&str, &str, &str, &str, &str); 3] = [
    (
        "temp_dir",
        "temporary-root",
        PLATFORM_FS,
        PLATFORM_FS_MODULE,
        "temp_dir outside platform::fs",
    ),
    (
        "current_exe",
        "current-executable",
        PLATFORM_PROCESS,
        PLATFORM_PROCESS_MODULE,
        "current_exe outside platform::process",
    ),
    (
        "current_dir",
        "working-directory",
        PLATFORM_PROCESS,
        PLATFORM_PROCESS_MODULE,
        "current_dir outside platform::process",
    ),
];

const STORE_DIRECTORY_VARIABLES: [&str; 2] = ["\"CRABINARY_STORE\"", "\"XDG_CACHE_HOME\""];
const AUTHORITY_DIRECTORY_VARIABLES: [&str; 1] = ["\"XDG_STATE_HOME\""];

/// Lookup of the store override and Linux cache variable is confined to platform.
fn store_directory_lookups(file: &File<'_>, findings: &mut Vec<Finding>) {
    variable_lookups(
        file,
        &STORE_DIRECTORY_VARIABLES,
        "store-directory",
        "store-directory lookup outside platform::fs",
        findings,
    );
}

/// Lookup of the Linux state variable is confined to platform.
fn authority_directory_lookups(file: &File<'_>, findings: &mut Vec<Finding>) {
    variable_lookups(
        file,
        &AUTHORITY_DIRECTORY_VARIABLES,
        "authority-directory",
        "authority-directory lookup outside platform::fs",
        findings,
    );
}

/// Lookup of the current process identifier is confined to platform.
fn process_identity_lookups(file: &File<'_>, findings: &mut Vec<Finding>) {
    let owned = file.path == PLATFORM_PROCESS || file.path.starts_with(PLATFORM_PROCESS_MODULE);
    if owned {
        return;
    }
    for (at, token) in file.code.iter().enumerate() {
        if file.is_test(token) || !process_identity_at(file, at) {
            continue;
        }
        findings.push(Finding::new(
            "process-identity",
            file.path,
            token.line,
            "process identity lookup outside platform::process",
        ));
    }
}

fn process_identity_at(file: &File<'_>, at: usize) -> bool {
    at >= 6
        && starts_with(
            &file.code[at - 6..=at],
            &["std", ":", ":", "process", ":", ":", "id"],
        )
}

const UNIX_FS_TRAITS: [&str; 4] = [
    "DirBuilderExt",
    "MetadataExt",
    "OpenOptionsExt",
    "PermissionsExt",
];

/// Unix filesystem extension traits are confined to platform.
fn unix_fs_trait_uses(file: &File<'_>, findings: &mut Vec<Finding>) {
    let owned = file.path.starts_with(PLATFORM_SOURCE);
    if owned {
        return;
    }
    for token in &file.code {
        if file.is_test(token) || !UNIX_FS_TRAITS.contains(&token.text) {
            continue;
        }
        findings.push(Finding::new(
            "unix-fs",
            file.path,
            token.line,
            "Unix filesystem extension outside platform",
        ));
    }
}

const OS_STRING_TRAITS: [&str; 2] = ["OsStrExt", "OsStringExt"];

/// OS-specific string extension traits are confined to platform.
fn os_string_uses(file: &File<'_>, findings: &mut Vec<Finding>) {
    if file.path.starts_with(PLATFORM_SOURCE) {
        return;
    }
    for token in &file.code {
        if file.is_test(token) || !OS_STRING_TRAITS.contains(&token.text) {
            continue;
        }
        findings.push(Finding::new(
            "os-string",
            file.path,
            token.line,
            "OS-specific string extension outside platform",
        ));
    }
}

fn variable_lookups(
    file: &File<'_>,
    variables: &[&str],
    rule: &'static str,
    message: &'static str,
    findings: &mut Vec<Finding>,
) {
    let owned = file.path == PLATFORM_FS || file.path.starts_with(PLATFORM_FS_MODULE);
    if owned {
        return;
    }
    for (at, token) in file.literal.iter().enumerate() {
        if file.is_test(token) || !(token.is("var") || token.is("var_os")) {
            continue;
        }
        let variable = file.literal.get(at + 2);
        let lookup = file.literal.get(at + 1).is_some_and(|token| token.is("("))
            && variable
                .is_some_and(|token| token.kind == Kind::Str && variables.contains(&token.text));
        if lookup {
            findings.push(Finding::new(rule, file.path, token.line, message));
        }
    }
}

/// Host path and process-identity primitives are confined to their platform owners.
fn host_primitives(file: &File<'_>, findings: &mut Vec<Finding>) {
    for (at, token) in file.code.iter().enumerate() {
        let current_dir_method = token.is("current_dir") && at > 0 && file.code[at - 1].is(".");
        if file.is_test(token) || current_dir_method {
            continue;
        }
        confined_host_primitive(file, token, findings);
    }
}

fn confined_host_primitive(file: &File<'_>, token: &Token<'_>, findings: &mut Vec<Finding>) {
    for (name, rule, owner_file, owner_module, message) in HOST_PRIMITIVES {
        let owned = file.path == owner_file || file.path.starts_with(owner_module);
        if !token.is(name) || owned {
            continue;
        }
        findings.push(Finding::new(rule, file.path, token.line, message));
    }
}

/// The constructors and the decoder that only named places may use.
fn calls(file: &File<'_>, findings: &mut Vec<Finding>) {
    for at in 0..file.code.len() {
        let rest = &file.code[at..];
        let line = rest[0].line;
        if let Some(message) = forbidden_call(file, &file.code[..at], rest) {
            findings.push(Finding::new("constructor", file.path, line, message));
        }
    }
}

fn forbidden_call(
    file: &File<'_>,
    before: &[Token<'_>],
    rest: &[Token<'_>],
) -> Option<&'static str> {
    if starts_with(rest, &["CandidateView", ":", ":", "new"]) {
        let allowed = file.path.starts_with("crates/gate/") || receipt_test(file, &rest[0]);
        return (!allowed).then_some("CandidateView::new outside gate");
    }
    table_call(file, rest).or_else(|| decode_call(file, before, rest))
}

fn table_call(file: &File<'_>, rest: &[Token<'_>]) -> Option<&'static str> {
    let constructs = starts_with(rest, &["ExpectedBindings", ":", ":", "new"])
        || starts_with(rest, &["ExpectedBindings", ":", ":", "default"]);
    let parses = starts_with(rest, &["Grant", ":", ":", "parse"]);
    if parses || constructs {
        let allowed = file.path == MAIN || file.is_test(&rest[0]);
        return (!allowed).then_some("grant table parsing outside crabinary main.rs");
    }
    None
}

fn decode_call(file: &File<'_>, before: &[Token<'_>], rest: &[Token<'_>]) -> Option<&'static str> {
    let decodes = starts_with(rest, &["decode_candidate", "("]) && !ends_with(before, &["fn"]);
    let allowed = file.path == ROLE || receipt_test(file, &rest[0]);
    (decodes && !allowed).then_some("decode_candidate outside the forced compiler entry")
}

fn receipt_test(file: &File<'_>, token: &Token<'_>) -> bool {
    file.path.starts_with("crates/receipt/") && file.is_test(token)
}

/// The type name `Overlay` and the unfinished-code macros.
fn words(file: &File<'_>, findings: &mut Vec<Finding>) {
    for (at, token) in file.code.iter().enumerate() {
        if file.in_stringify(at) {
            continue;
        }
        let banged = file.code.get(at + 1).is_some_and(|t| t.is("!"));
        if token.is("Overlay") {
            let message = "the type name Overlay is forbidden";
            findings.push(Finding::new("overlay", file.path, token.line, message));
        } else if banged && (token.is("todo") || token.is("unimplemented")) {
            let message = format!("{}! is forbidden", token.text);
            findings.push(Finding::new("todo", file.path, token.line, message));
        }
    }
}

fn attributes(file: &File<'_>, listed: &Listed, findings: &mut Vec<Finding>) {
    let code = &file.code;
    let Ok(close) = groups(code) else {
        return;
    };
    for at in (0..code.len()).filter(|&at| code[at].is("#")) {
        let open = at + 1 + usize::from(code.get(at + 1).is_some_and(|t| t.is("!")));
        if !code.get(open).is_some_and(|t| t.is("[")) {
            continue;
        }
        let body = &code[open + 1..close[open]];
        if suppresses(body) && !(listed.allows_unsafe(file.path) && expects_unsafe(body)) {
            let message = "lint suppression attribute";
            findings.push(Finding::new(
                "lint-attribute",
                file.path,
                code[at].line,
                message,
            ));
        }
    }
}

fn suppresses(body: &[Token<'_>]) -> bool {
    let head = body.first().map_or("", |t| t.text);
    let conditional = head == "cfg_attr"
        && body
            .windows(2)
            .any(|w| (w[0].is("allow") || w[0].is("expect")) && w[1].is("("));
    head == "allow" || head == "expect" || conditional
}

fn expects_unsafe(body: &[Token<'_>]) -> bool {
    let shape = ["expect", "(", "unsafe_code", ",", "reason", "=", ")"];
    body.len() == shape.len() && starts_with(body, &shape)
}

/// Source seeds with the names that only an exempt literal may hold.
#[cfg(test)]
pub(super) mod seeds {
    pub(crate) const CASE_LITERAL: &str = "const C: &str = \"ProptestConfig\";\n";
    pub(crate) const CASE_CODE: &str = "const C: u32 = with_cases;\n";
    pub(crate) const TABLE_WRITE: &str =
        "fn f() { std::fs::write(\"crates/crabinary/grants.json\", b\"\"); }\n";
    pub(crate) const RERUN: &str =
        "fn main() { println!(\"cargo:rerun-if-changed=grants.json\"); }\n";
}
