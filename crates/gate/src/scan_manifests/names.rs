//! Forbidden names. This file may hold them inside string literals.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use toml::{Table, Value};

use super::Finding;
use super::tree::{Manifest, Member, Tree};
use crate::scan_floor::lex::{self, Kind, Token};

pub(super) const LLVM: &str = "no LLVM binding";
const COMPILER: &str = "rustc_* confinement";
const KERNEL: &str = "ra-ap-rustc_* confinement";
const BOOTSTRAP: &str = "RUSTC_BOOTSTRAP scope";

const COMPILER_PREFIX: &str = "rustc_";
const LITERAL_ESCAPER: &str = "rustc_literal_escaper";
const KERNEL_PREFIX: &str = "ra_ap_rustc_";
const BOOTSTRAP_NAME: &str = "RUSTC_BOOTSTRAP";
const KERNEL_CRATES: [&str; 3] = ["crates/resolve", "crates/syntax", "crates/typing"];
const EXEMPT: [&str; 3] = [
    "crates/gate/src/scan_floor/names.rs",
    "crates/gate/src/scan_manifests/names.rs",
    "crates/gate/src/fault.rs",
];

pub(super) const SYNTAX_OUTSIDE: &[&str] = &["ra-ap-rustc_lexer", "rustc-literal-escaper"];
pub(super) const RESOLVE_OUTSIDE: &[&str] = &["ra-ap-rustc_parse_format"];
pub(super) const TYPING_OUTSIDE: &[&str] = &[
    "ra-ap-rustc_type_ir",
    "ra-ap-rustc_next_trait_solver",
    "ra-ap-rustc_abi",
    "ra-ap-rustc_pattern_analysis",
    "ra-ap-rustc_index",
    "ra-ap-rustc_ast_ir",
    "ra-ap-rustc_hashes",
    "ra-ap-rustc_type_ir_macros",
    "ra-ap-rustc_index_macros",
];

pub(super) fn llvm_binding(name: &str) -> bool {
    matches!(name, "llvm-sys" | "inkwell")
}

/// The rules over the root and member manifests.
pub(super) fn check_manifests(tree: &Tree, findings: &mut Vec<Finding>) {
    check_keys(&tree.workspace, &tree.workspace.table, findings);
    for member in &tree.members {
        check_keys(&member.manifest, &member.manifest.table, findings);
        check_dependencies(member, findings);
    }
    check_shared(tree, findings);
}

fn check_dependencies(member: &Member, findings: &mut Vec<Finding>) {
    let path = &member.manifest.path;
    for dependency in &member.dependencies {
        let line = member.manifest.line_of(&dependency.key);
        let renamed = (dependency.package != dependency.key).then_some(&dependency.package);
        let names = std::iter::once(&dependency.key).chain(renamed);
        let found = names.filter_map(|name| dependency_name(name, path));
        findings.extend(found.map(|(rule, detail)| Finding::new(path, line, rule, detail)));
    }
}

fn dependency_name(name: &str, manifest: &Path) -> Option<(&'static str, String)> {
    if llvm_binding(name) {
        return Some((LLVM, format!("`{name}` is an LLVM binding crate")));
    }
    let name = name.replace('-', "_");
    let outside = name.starts_with(KERNEL_PREFIX) && !kernel_crate(manifest);
    outside.then(|| (KERNEL, format!("`{name}` is outside its crates")))
}

fn check_shared(tree: &Tree, findings: &mut Vec<Finding>) {
    let shared = tree.workspace.table.get("workspace");
    let shared = shared
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Value::as_table);
    for (key, value) in shared.into_iter().flatten() {
        let package = value.get("package").and_then(Value::as_str);
        if llvm_binding(package.unwrap_or(key)) {
            let line = tree.workspace.line_of(key);
            let detail = format!("`{key}` is an LLVM binding crate");
            findings.push(Finding::new(&tree.workspace.path, line, LLVM, detail));
        }
    }
}

/// Every key, and every renamed package, that starts with the compiler prefix.
fn check_keys(manifest: &Manifest, table: &Table, findings: &mut Vec<Finding>) {
    for (key, value) in table {
        let renamed = value.as_str().filter(|_| key == "package");
        let names = [Some(key.as_str()), renamed].into_iter().flatten();
        findings.extend(
            names
                .filter(|name| compiler_name(name, &manifest.path))
                .map(|name| compiler_key(manifest, name)),
        );
        check_nested(manifest, value, findings);
    }
}

fn compiler_key(manifest: &Manifest, name: &str) -> Finding {
    let line = manifest.line_of(name);
    let detail = format!("`{name}` is outside `crates/reference_1_100`");
    Finding::new(&manifest.path, line, COMPILER, detail)
}

fn check_nested(manifest: &Manifest, value: &Value, findings: &mut Vec<Finding>) {
    match value {
        Value::Table(table) => check_keys(manifest, table, findings),
        Value::Array(values) => {
            for value in values {
                check_nested(manifest, value, findings);
            }
        }
        _ => {}
    }
}

fn compiler_name(name: &str, path: &Path) -> bool {
    let escaper = name == LITERAL_ESCAPER && path.starts_with("crates/syntax");
    name.starts_with(COMPILER_PREFIX) && !escaper && !path.starts_with("crates/reference_1_100")
}

fn kernel_crate(path: &Path) -> bool {
    KERNEL_CRATES.iter().any(|dir| path.starts_with(dir))
}

/// Record `path`'s member if the file names a `rustc_*` crate.
pub(super) fn record_compiler_member(
    tree: &Tree,
    path: &Path,
    tokens: &[Token<'_>],
    namers: &mut BTreeSet<String>,
) {
    let Some(member) = tree
        .members
        .iter()
        .find(|member| path.starts_with(&member.dir))
    else {
        return;
    };
    let names_compiler = tokens.iter().any(|token| {
        let word = token.text.trim_start_matches("r#");
        matches!(token.kind, Kind::Ident)
            && word.starts_with(COMPILER_PREFIX)
            && word != LITERAL_ESCAPER
    });
    if names_compiler {
        namers.insert(member.name.clone());
    }
}

/// Report unless exactly one member names a `rustc_*` crate.
pub(super) fn check_compiler_count(
    tree: &Tree,
    namers: &BTreeSet<String>,
    findings: &mut Vec<Finding>,
) {
    let stage = tree.root.join("crates/gate/stage");
    let Ok(stage) = fs::read_to_string(stage) else {
        return;
    };
    if stage.trim() == "S0" {
        return;
    }
    if namers.len() != 1 {
        let line = tree.workspace.line_of("members");
        let detail = format!(
            "workspace members naming a rustc_* crate: {} (expected 1)",
            namers.len()
        );
        findings.push(Finding::new(&tree.workspace.path, line, COMPILER, detail));
    }
}

/// The token rules of one Rust source file over its literal stream.
pub(super) fn check_rust(path: &Path, tokens: &[Token<'_>], findings: &mut Vec<Finding>) {
    let exempt = EXEMPT.iter().any(|file| path == Path::new(file));
    for token in tokens {
        match token.kind {
            Kind::Str if !exempt => check_words(path, token, findings),
            Kind::Ident => {
                let word = token.text.trim_start_matches("r#");
                check_identifier(path, token.line, word, findings);
            }
            _ => {}
        }
    }
}

fn check_words(path: &Path, token: &Token<'_>, findings: &mut Vec<Finding>) {
    for word in lex::words(token.text) {
        check_literal(path, token.line, word, findings);
    }
}

fn check_literal(path: &Path, line: u32, word: &str, findings: &mut Vec<Finding>) {
    let host_driver = word == "rustc_driver" && path.starts_with("crates/platform/");
    if compiler_name(word, path) && !host_driver {
        let detail = format!("`{word}` in a string literal");
        findings.push(Finding::new(path, line, COMPILER, detail));
    }
    if word.contains(BOOTSTRAP_NAME) {
        let detail = "the variable is named in a string literal";
        findings.push(Finding::new(path, line, BOOTSTRAP, detail));
    }
}

fn check_identifier(path: &Path, line: u32, word: &str, findings: &mut Vec<Finding>) {
    if compiler_name(word, path) {
        let detail = format!("identifier `{word}`");
        findings.push(Finding::new(path, line, COMPILER, detail));
    }
    if word.starts_with(KERNEL_PREFIX) && !kernel_crate(path) {
        let detail = format!("identifier `{word}`");
        findings.push(Finding::new(path, line, KERNEL, detail));
    }
    if word == BOOTSTRAP_NAME {
        let detail = "the variable is an identifier";
        findings.push(Finding::new(path, line, BOOTSTRAP, detail));
    }
}

/// The text rule of one file that is not Rust source.
pub(super) fn check_text(path: &Path, bytes: &[u8], findings: &mut Vec<Finding>) {
    if path == Path::new("scripts/build_adapter") {
        return;
    }
    let name = BOOTSTRAP_NAME.as_bytes();
    let found = bytes.windows(name.len()).position(|window| window == name);
    let Some(at) = found else {
        return;
    };
    let newlines = bytes[..at].split(|&byte| byte == b'\n').count();
    let line = u32::try_from(newlines).unwrap_or(u32::MAX);
    let detail = "the variable is named outside `scripts/build_adapter`";
    findings.push(Finding::new(path, line, BOOTSTRAP, detail));
}

/// Planted text of the scan's own tests.
#[cfg(test)]
pub(super) mod planted {
    /// Path, text to append, and the rule that must report it.
    pub(crate) const APPENDED: &[(&str, &str, &str)] = &[
        (
            "crates/receipt/src/lib.rs",
            "const A: &str = \"RUSTC_BOOTSTRAP\";\n",
            "RUSTC_BOOTSTRAP scope",
        ),
        (
            "crates/receipt/src/lib.rs",
            "const RUSTC_BOOTSTRAP: u8 = 0;\n",
            "RUSTC_BOOTSTRAP scope",
        ),
        (
            "scripts/check",
            "RUSTC_BOOTSTRAP=1\n",
            "RUSTC_BOOTSTRAP scope",
        ),
        ("Cargo.toml", "# RUSTC_BOOTSTRAP\n", "RUSTC_BOOTSTRAP scope"),
        (
            "crates/receipt/src/lib.rs",
            "const B: &str = \"rustc_middle\";\n",
            "rustc_* confinement",
        ),
        (
            "crates/receipt/src/lib.rs",
            "extern crate rustc_middle;\n",
            "rustc_* confinement",
        ),
        (
            "crates/receipt/src/lib.rs",
            "use rustc_literal_escaper as escaper;\n",
            "rustc_* confinement",
        ),
        (
            "crates/receipt/src/lib.rs",
            "use ra_ap_rustc_lexer as lexer;\n",
            "ra-ap-rustc_* confinement",
        ),
        (
            "crates/receipt/src/lib.rs",
            "pub use std::fmt::Write;\n",
            "pub use",
        ),
        (
            "crates/receipt/src/lib.rs",
            "pub use {crate::Own, ::sha2::Sha256};\n",
            "pub use",
        ),
        (
            "crates/gate/Cargo.toml",
            "reference_1_100 = { path = \"../reference_1_100\" }\n",
            "adapter dependency",
        ),
        (
            "crates/gate/Cargo.toml",
            "rustc_driver = { package = \"reference_1_100\", path = \"../reference_1_100\" }\n",
            "rustc_* confinement",
        ),
        (
            "crates/gate/Cargo.toml",
            "crabinary = { path = \"../crabinary\" }\n",
            "allowed edges",
        ),
        (
            "crates/receipt/Cargo.toml",
            "[build-dependencies]\ngate = { path = \"../gate\" }\n",
            "allowed edges",
        ),
        (
            "crates/gate/Cargo.toml",
            "anyhow = \"1\"\n",
            "outside dependencies",
        ),
        (
            "crates/gate/Cargo.toml",
            "ra-ap-rustc_lexer = \"0.1\"\n",
            "ra-ap-rustc_* confinement",
        ),
        (
            "crates/gate/Cargo.toml",
            "inkwell = \"0.1\"\n",
            "no LLVM binding",
        ),
        (
            "Cargo.lock",
            "[[package]]\nname = \"llvm-sys\"\nversion = \"1.0.0\"\n",
            "no LLVM binding",
        ),
        (
            "Cargo.lock",
            "[[package]]\nname = \"extra\"\nversion = \"1.0.0\"\n",
            "authorized packages",
        ),
        (
            "Cargo.lock",
            "[[package]]\nname = \"cranelift-codegen\"\nversion = \"1.0.0\"\n\
             [[package]]\nname = \"cranelift-codegen\"\nversion = \"2.0.0\"\n",
            "one cranelift version",
        ),
        (
            ".cargo/config.toml",
            "[source.other]\ndirectory = \"elsewhere\"\n",
            "source replacement",
        ),
        (
            ".github/workflows/check.yml",
            "      - uses: actions/checkout@v4\n",
            "uses: digest",
        ),
    ];

    /// The same text is legal inside a string literal of an exempt file.
    pub(crate) const EXEMPT_TEXT: &str = "const A: &str = \"RUSTC_BOOTSTRAP rustc_middle\";\n";
    pub(crate) const KERNEL_LEXER: &str = "ra-ap-rustc_lexer";
    pub(crate) const KERNEL_ESCAPER: &str = "rustc-literal-escaper";
    pub(crate) const KERNEL_MANIFEST: &str = "[package]\nname = \"syntax\"\nversion = \"0.1.0\"\n\
         [dependencies]\nra-ap-rustc_lexer = \"0.1\"\nrustc-literal-escaper = \"0.0.8\"\n";
    pub(crate) const KERNEL_SOURCE: &str =
        "use ra_ap_rustc_lexer as lexer;\nuse rustc_literal_escaper as escaper;\n";
}
