//! The allowed-edge table of the record.

use super::names::{RESOLVE_OUTSIDE, SYNTAX_OUTSIDE, TYPING_OUTSIDE};

/// One row: the workspace crates and outside packages that a crate may name.
pub(super) struct Row {
    pub(super) name: &'static str,
    /// First delivery stage of the crate, as the number of its id.
    pub(super) first: u8,
    /// Workspace crates besides the leaf `receipt`.
    pub(super) crates: &'static [&'static str],
    pub(super) outside: &'static [&'static str],
    pub(super) dev: &'static [&'static str],
}

const fn row(
    name: &'static str,
    first: u8,
    crates: &'static [&'static str],
    outside: &'static [&'static str],
) -> Row {
    Row {
        name,
        first,
        crates,
        outside,
        dev: &["proptest"],
    }
}

const OWN_FRONT: &[&str] = &["syntax", "resolve", "typing", "body", "instantiate"];
const JSON: &[&str] = &["sonic-rs", "serde"];

pub(super) const CRATES: [Row; 22] = [
    row(
        "crabinary",
        0,
        &[
            "instance",
            "generate",
            "store",
            "platform",
            "derive",
            "effect",
            "package",
            "runner",
            "editor",
            "syntax",
            "resolve",
            "typing",
            "body",
            "instantiate",
            "assemble",
            "lint",
            "doc",
            "format",
        ],
        &["libc", "sonic-rs", "serde"],
    ),
    row("receipt", 0, &[], &["sha2", "sonic-rs", "serde"]),
    Row {
        name: "gate",
        first: 0,
        crates: &[
            "instance",
            "generate",
            "store",
            "platform",
            "derive",
            "effect",
            "package",
            "runner",
            "editor",
            "syntax",
            "resolve",
            "typing",
            "body",
            "instantiate",
            "assemble",
            "lint",
            "doc",
            "format",
        ],
        outside: &["sonic-rs", "serde", "toml", "libc"],
        dev: &["proptest", "rustsec"],
    },
    row("platform", 1, &[], &[]),
    row(
        "reference_1_100",
        1,
        &[
            "instance", "platform", "syntax", "resolve", "typing", "body",
        ],
        &[],
    ),
    row("instance", 1, &[], &[]),
    row(
        "generate",
        1,
        &["instance"],
        &[
            "cranelift-codegen",
            "cranelift-frontend",
            "cranelift-module",
            "cranelift-object",
            "target-lexicon",
            "object",
            "gimli",
        ],
    ),
    row("store", 1, &[], &[]),
    row("derive", 2, &["store", "effect"], &[]),
    row("effect", 2, &["store"], &["libc", "sonic-rs", "serde"]),
    row(
        "package",
        2,
        &[],
        &[
            "cargo-util-schemas",
            "cargo-platform",
            "sonic-rs",
            "serde",
            "toml",
        ],
    ),
    row("runner", 2, &["effect"], &[]),
    row(
        "editor",
        3,
        &["effect", "store", "syntax", "resolve", "typing", "body"],
        JSON,
    ),
    row("syntax", 5, &[], SYNTAX_OUTSIDE),
    row("resolve", 6, &["syntax"], RESOLVE_OUTSIDE),
    row(
        "typing",
        7,
        &["syntax", "resolve", "instance"],
        TYPING_OUTSIDE,
    ),
    row("body", 8, &["syntax", "resolve", "typing", "instance"], &[]),
    row("instantiate", 9, &["typing", "body", "instance"], &[]),
    row("assemble", 9, &["generate", "effect"], &["libc", "object"]),
    row("lint", 10, OWN_FRONT, &[]),
    row("doc", 10, OWN_FRONT, &[]),
    row("format", 10, OWN_FRONT, &[]),
];
