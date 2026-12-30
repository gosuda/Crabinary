use super::Repo;
use crate::scan_floor::scan;

const RECEIPT: &str = "crates/receipt/src/lib.rs";
const GATE_RUN: &str = "crates/gate/src/run.rs";

const PERMITTED_SOURCES: [&str; 13] = [
    "const EXAMPLE: &str = stringify!(use receipt::hidden::Target;);\n",
    "const T: &str = stringify!(todo!());\n",
    "const U: &str = stringify!(unimplemented!());\n",
    "const O: &str = stringify!(struct Overlay;);\n",
    "const B: &str = stringify![todo!() Overlay use receipt::hidden::Target;];\n",
    "const C: &str = stringify! { struct Overlay; use receipt::hidden::Target; todo!(); };\n",
    "const Q1: &str = core::stringify!(todo!());\n",
    "const Q2: &str = ::core::stringify!(struct Overlay;);\n",
    "const Q3: &str = std::stringify!(use receipt::hidden::Target;);\n",
    "const Q4: &str = ::std::stringify!(unimplemented!());\n",
    "const N: &str = concat!(\"a\", stringify!(x(y[z{todo!()}])));\n",
    "#[cfg(unix)]\nconst G: &str = stringify!(#[cfg(test)] fn f() { todo!(); });\n",
    "macro_rules! m { () => { stringify!(use receipt::hidden::Target; todo!() Overlay) }; }\n",
];

const EXTRA_PERMITTED: [&str; 5] = [
    "macro_rules! stringify { ($x:expr) => { $x }; }\nconst S: &str = core::stringify!(todo!());\n",
    "const A: &str = stringify!(macro_rules! stringify { () => {} });\nconst B: &str = stringify!(todo!());\n",
    "macro_rules! m { ($($t:tt)*) => {}; }\nfn f() { m!(todo stringify!(x) !); }\n",
    "const E: &str = stringify!();\nconst P: &str = stringify!(\")\" todo!());\n",
    "fn f() { let _ = (::std::stringify!(use receipt::hidden::Target;)); }\n",
];

const REJECTED_CASES: [(&str, &str); 10] = [
    (
        "todo",
        "const S: &str = stringify!(todo!());\nfn f() { todo!(); }\n",
    ),
    (
        "overlay",
        "const S: &str = stringify!(struct Overlay;);\nstruct Overlay;\n",
    ),
    (
        "private-path",
        "const S: &str = stringify!(use receipt::hidden::A;);\nuse receipt::hidden::B;\n",
    ),
    (
        "todo",
        "const S: &str = concat!(todo!(), stringify!(struct Overlay;));\n",
    ),
    ("todo", "const S: &str = other::stringify!(todo!());\n"),
    (
        "overlay",
        "const S: &str = evil::core::stringify!(struct Overlay;);\n",
    ),
    (
        "private-path",
        "const S: &str = crate::stringify!(use receipt::hidden::A;);\n",
    ),
    (
        "todo",
        "macro_rules! stringify { ($x:expr) => { $x }; }\nfn f() { stringify!(todo!()); }\n",
    ),
    ("todo", "#[cfg(unix)]\nfn f() { todo!(); }\n"),
    (
        "private-path",
        "const S: &str = stringify!(use receipt::open::A;);\nfn f() { let _ = receipt::hidden::B; }\n",
    ),
];

pub(super) fn permitted_examples() {
    for source in PERMITTED_SOURCES.into_iter().chain(EXTRA_PERMITTED) {
        let repo = Repo::new();
        repo.write(RECEIPT, "mod hidden;\npub mod open;\n");
        repo.write(GATE_RUN, source);
        repo.clean();
    }
    phantom_module_declaration_ignored();
}

fn phantom_module_declaration_ignored() {
    let repo = Repo::new();
    repo.write(
        RECEIPT,
        "pub mod open;\nconst DOC: &str = stringify!(mod open; mod phantom;);\n",
    );
    repo.write(GATE_RUN, "use receipt::open::A;\n");
    repo.clean();
}

pub(super) fn rejected_cases() {
    for (rule, source) in REJECTED_CASES {
        let repo = Repo::new();
        repo.write(RECEIPT, "mod hidden;\npub mod open;\n");
        repo.write(GATE_RUN, source);
        repo.rejects(rule, GATE_RUN);
    }
    multiline_line_number_preserved();
}

fn multiline_line_number_preserved() {
    let repo = Repo::new();
    repo.write(
        RECEIPT,
        "const S: &str = stringify!(\n    todo!()\n    Overlay\n);\nfn f() { todo!(); }\n",
    );
    let report = scan(repo.path()).expect("scan succeeds");
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].rule, "todo");
    assert_eq!(report.findings[0].line, 5);
}
