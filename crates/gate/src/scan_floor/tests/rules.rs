use super::Repo;
use crate::scan_floor::command;
use crate::scan_floor::names::seeds;

const RECEIPT: &str = "crates/receipt/src/lib.rs";

const SEEDS: [(&str, &str, &str); 28] = [
    ("unsafe", RECEIPT, "fn f() { unsafe { g() } }\n"),
    ("ignore", RECEIPT, "#[ignore]\nfn f() {}\n"),
    ("proptest-config", RECEIPT, seeds::CASE_LITERAL),
    (
        "proptest-config",
        "crates/gate/src/fault.rs",
        seeds::CASE_CODE,
    ),
    ("grants-table", RECEIPT, seeds::TABLE_WRITE),
    ("grants-table", RECEIPT, seeds::RERUN),
    ("overlay", RECEIPT, "struct Overlay;\n"),
    ("todo", RECEIPT, "fn f() { todo!() }\n"),
    ("todo", RECEIPT, "fn f() { unimplemented!() }\n"),
    (
        "lint-attribute",
        RECEIPT,
        "#[allow(dead_code)]\nfn f() {}\n",
    ),
    ("comment", RECEIPT, "// note\nfn f() {}\n"),
    (
        "constructor",
        RECEIPT,
        "fn f() { CandidateView::new(a, b, c, d); }\n",
    ),
    (
        "constructor",
        "crates/crabinary/src/cli.rs",
        "fn f() { receipt::decode_candidate(&l); }\n",
    ),
    (
        "constructor",
        RECEIPT,
        "fn f() { Grant::parse(t, p, e); }\n",
    ),
    (
        "constructor",
        "crates/gate/src/run.rs",
        "fn f() { ExpectedBindings::new(rows); }\n",
    ),
    (
        "complexity",
        RECEIPT,
        "fn f(a: bool) { a && a && a && a && a && a && a && a && a && a; }\n",
    ),
    (
        "test-entry",
        RECEIPT,
        "#[test]\nfn f() { let a = 1; check(a); }\n",
    ),
    (
        "temporary-root",
        RECEIPT,
        "fn f() { std::env::temp_dir(); }\n",
    ),
    (
        "current-executable",
        RECEIPT,
        "fn f() { std::env::current_exe(); }\n",
    ),
    (
        "working-directory",
        RECEIPT,
        "fn f() { std::env::current_dir(); }\n",
    ),
    (
        "store-directory",
        RECEIPT,
        "fn f() { std::env::var_os(\"CRABINARY_STORE\"); }\n",
    ),
    (
        "store-directory",
        RECEIPT,
        "fn f() { std::env::var(\"XDG_CACHE_HOME\"); }\n",
    ),
    (
        "authority-directory",
        RECEIPT,
        "fn f() { std::env::var_os(\"XDG_STATE_HOME\"); }\n",
    ),
    (
        "authority-directory",
        RECEIPT,
        "fn f() { std::env::var(\"XDG_STATE_HOME\"); }\n",
    ),
    (
        "process-identity",
        RECEIPT,
        "fn f() { std::process::id(); }\n",
    ),
    (
        "unix-fs",
        RECEIPT,
        "use std::os::unix::fs::OpenOptionsExt;\n",
    ),
    (
        "os-string",
        "crates/receipt/src/request.rs",
        "use std::os::unix::ffi::OsStrExt;\n",
    ),
    (
        "os-string",
        "crates/store/src/restart.rs",
        "use std::os::unix::ffi::OsStringExt;\n",
    ),
];

const PERMITTED: [(&str, &str); 22] = [
    (
        RECEIPT,
        "#[cfg(test)]\nmod tests { fn f() { Grant::parse(t, p, e); CandidateView::new(a); } }\n",
    ),
    (
        "crates/gate/src/run.rs",
        "#[cfg(test)]\nmod tests { fn f() { ExpectedBindings::new(r); } }\n",
    ),
    (RECEIPT, "const M: &str = \"todo!() unsafe Overlay\";\n"),
    ("crates/gate/src/fault.rs", seeds::CASE_LITERAL),
    ("crates/crabinary/build.rs", seeds::RERUN),
    (
        RECEIPT,
        "#[cfg(test)]\nmod tests { const P: &str = \"crates/crabinary/grants.json\"; }\n",
    ),
    (
        "crates/gate/corpus/fixtures/asm.rs",
        "fn f() { unsafe { asm!(\"\") } }\n",
    ),
    (
        "crates/platform/src/fs.rs",
        "fn f() { std::env::temp_dir(); }\n",
    ),
    (
        "crates/platform/src/fs/temporary.rs",
        "fn f() { std::env::temp_dir(); }\n",
    ),
    (
        RECEIPT,
        "#[cfg(test)]\nmod tests { fn f() { use std::env::temp_dir; temp_dir(); } }\n",
    ),
    (
        "crates/platform/src/process.rs",
        "fn f() { std::env::current_exe(); }\n",
    ),
    (
        RECEIPT,
        "#[cfg(test)]\nmod tests { fn f() { use std::env::current_exe; current_exe(); } }\n",
    ),
    (
        "crates/platform/src/process/working_directory.rs",
        "fn f() { std::env::current_dir(); }\n",
    ),
    (
        RECEIPT,
        "#[cfg(test)]\nmod tests { fn f() { use std::env::current_dir; current_dir(); } }\n",
    ),
    (
        RECEIPT,
        "fn f(command: &mut Command) { command.current_dir(\"fixture\"); }\n",
    ),
    (
        "crates/platform/src/fs/store_directory.rs",
        "fn f() { std::env::var_os(\"CRABINARY_STORE\"); std::env::var_os(\"XDG_CACHE_HOME\"); }\n",
    ),
    (
        RECEIPT,
        "fn f(command: &mut Command) { command.env(\"XDG_CACHE_HOME\", \"fixture\"); }\n",
    ),
    (
        "crates/platform/src/fs/authority_directory.rs",
        "fn f() { std::env::var_os(\"XDG_STATE_HOME\"); }\n",
    ),
    (
        "crates/platform/src/process/identity.rs",
        "fn f() { std::process::id(); }\n",
    ),
    (
        "crates/platform/src/fs/private.rs",
        "use std::os::unix::fs::OpenOptionsExt;\n",
    ),
    (
        "crates/receipt/src/request.rs",
        "fn f(value: &std::ffi::OsStr) { value.as_encoded_bytes(); }\n",
    ),
    (
        "crates/platform/src/fs/path_encoding.rs",
        "use std::os::unix::ffi::OsStringExt;\n",
    ),
];

pub(super) fn empty_root() {
    let scratch = crate::fixture::Scratch::new();
    let root = scratch.path().display().to_string();
    assert_eq!(command(&[root]).err().map(|f| f.code), Some(2));
}

pub(super) fn seeded() {
    for (rule, path, source) in SEEDS {
        let repo = Repo::new();
        repo.write(path, source);
        repo.rejects(rule, path);
    }
    private_path();
}

fn private_path() {
    let repo = Repo::new();
    repo.write("crates/receipt/src/lib.rs", "mod hidden;\npub mod open;\n");
    repo.write(
        "crates/gate/src/run.rs",
        "use receipt::{open::A, hidden::B};\n",
    );
    repo.rejects("private-path", "crates/gate/src/run.rs");
}

pub(super) fn permitted() {
    for (path, source) in PERMITTED {
        let repo = Repo::new();
        repo.write(path, source);
        repo.clean();
    }
}

pub(super) fn listed_paths() {
    let repo = Repo::new();
    repo.row("Unsafe code", RECEIPT, "2999-01-01");
    repo.write(
        RECEIPT,
        "#[expect(unsafe_code, reason = \"load\")]\nfn f() {\n// SAFETY: held\nunsafe { g() }\n}\n",
    );
    repo.clean();
    repo.write(RECEIPT, "fn f() {\n unsafe { g() }\n}\n");
    repo.rejects("safety-comment", RECEIPT);
}

pub(super) fn invalid_rows() {
    let rows = [
        ("Unsafe code", RECEIPT, "2000-01-01"),
        ("Unsafe code", RECEIPT, "soon"),
        ("Unsafe code", RECEIPT, ""),
        ("Unsafe code", "crates/receipt/src/none.rs", "2999-01-01"),
        ("Module size", RECEIPT, "2999-01-01"),
        ("Unknown", RECEIPT, "2999-01-01"),
        ("Unsafe code", RECEIPT, "when the adapter is removed"),
    ];
    for (rule, path, expiry) in rows {
        let repo = Repo::new();
        repo.write(RECEIPT, "fn f() {}\n");
        repo.row(rule, path, expiry);
        repo.rejects("exceptions", "CONSTRAINTS.md");
    }
}

pub(super) fn narrow_test_code() {
    let sources = [
        "struct S { #[cfg(test)] a: u8, b: u8 }\nfn f() { Grant::parse(t, p, e); }\n",
        "struct S {\n#[cfg(test)] a: u8\n}\nfn f() { Grant::parse(t, p, e); }\n",
        "enum E { #[cfg(test)] A, B }\nfn f() { Grant::parse(t, p, e); }\n",
        "fn f() { match x { #[cfg(test)] 1 => a, _ => Grant::parse(t, p, e), } }\n",
        "fn f() { S { #[cfg(test)] a: a < b, b: Grant::parse(t, p, e) }; }\n",
        "#[cfg(any(test, unix))]\nfn f() { Grant::parse(t, p, e); }\n",
        "#[cfg(all(unix, any(test, windows)))]\nfn f() { Grant::parse(t, p, e); }\n",
    ];
    for source in sources {
        let repo = Repo::new();
        repo.write(RECEIPT, source);
        repo.rejects("constructor", RECEIPT);
    }
}

pub(super) fn nested_inner_cfg_test() {
    let repo = Repo::new();
    repo.write(
        RECEIPT,
        "mod x {\n#![cfg(test)]\nfn f() { Grant::parse(t, p, e); }\n}\n",
    );
    repo.clean();
    repo.write(
        RECEIPT,
        "mod x { #![cfg(test)] }\nfn f() { Grant::parse(t, p, e); }\n",
    );
    repo.rejects("constructor", RECEIPT);
}

pub(super) fn test_module_in_inline_module() {
    let repo = Repo::new();
    let call = "fn f() { Grant::parse(t, p, e); }\n";
    repo.write(RECEIPT, "mod a {\n#[cfg(test)]\nmod b;\n}\n");
    repo.write("crates/receipt/src/a/b.rs", call);
    repo.clean();
    repo.write("crates/receipt/src/b.rs", call);
    repo.rejects("constructor", "crates/receipt/src/b.rs");
}

pub(super) fn whole_test_items() {
    let sources = [
        "#[cfg(test)]\nfn f<A, B>(a: A, b: B) { Grant::parse(t, p, e); }\n",
        "#[cfg(test)]\nimpl<T> S for U<T> where T: A, T: B { fn f() { Grant::parse(t, p, e); } }\n",
        "#[cfg(all(unix, test))]\npub(crate) fn f() { Grant::parse(t, p, e); }\n",
        "struct S {\n#[cfg(test)] a: Map<A, [u8; Grant::parse(t, p, e)]>,\n}\n",
    ];
    for source in sources {
        let repo = Repo::new();
        repo.write(RECEIPT, source);
        repo.clean();
    }
}

pub(super) fn symlinked_source() {
    let repo = Repo::new();
    repo.write("elsewhere.rs", "fn f() { todo!() }\n");
    repo.write(RECEIPT, "fn f() {}\n");
    let link = repo.path().join("crates/receipt/src/linked.rs");
    let linked = platform::fs::symlink(&repo.path().join("elsewhere.rs"), &link);
    assert!(linked.is_ok(), "{linked:?}");
    repo.tool_error("crates/receipt/src/linked.rs");
}
