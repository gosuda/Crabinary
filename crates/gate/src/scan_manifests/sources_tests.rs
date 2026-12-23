use std::os::unix::fs::PermissionsExt as _;

use super::names::planted;
use super::scan;
use super::tests::{advance, append, clean, code, rules};
use crate::fixture::Scratch;

fn write_executable(tree: &Scratch, name: &str, marker: &str) {
    tree.write(
        name,
        &format!(
            "#!/bin/sh\nprintf override >> \"{}\"\n",
            tree.path().join(marker).display()
        ),
    );
    let path = tree.path().join(name);
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn kernel_crate_is_legal_in_syntax() {
    assert_kernel_crate_is_legal_in_syntax();
}

fn assert_kernel_crate_is_legal_in_syntax() {
    let tree = clean();
    advance(&tree, 5);
    tree.write("crates/syntax/Cargo.toml", planted::KERNEL_MANIFEST);
    tree.write("crates/syntax/src/lib.rs", planted::KERNEL_SOURCE);
    vendor_kernel(&tree);
    assert_eq!(rules(&tree), Vec::<&str>::new());
}

fn vendor_kernel(tree: &Scratch) {
    for (name, version, checksum) in [
        (planted::KERNEL_LEXER, "0.1.0", "10".repeat(32)),
        (planted::KERNEL_ESCAPER, "0.0.8", "20".repeat(32)),
    ] {
        tree.write(
            &format!("vendor/{name}/Cargo.toml"),
            &format!(
                "[package]
name = \"{name}\"
version = \"{version}\"
edition = \"2021\"
license = \"MIT\"
"
            ),
        );
        tree.write(&format!("vendor/{name}/src/lib.rs"), "");
        tree.write(
            &format!("vendor/{name}/.cargo-checksum.json"),
            &format!(r#"{{"files":{{}},"package":"{checksum}"}}"#),
        );
        append(
            tree,
            "CONSTRAINTS.md",
            &format!(
                "| `{name}` | {version} | MIT | `{checksum}` | D14 |
"
            ),
        );
        append(
            tree,
            "Cargo.lock",
            &format!(
                "[[package]]
name = \"{name}\"
version = \"{version}\"
source = \"registry+https://github.com/rust-lang/crates.io-index\"
checksum = \"{checksum}\"
"
            ),
        );
    }
    let lock = std::fs::read_to_string(tree.path().join("Cargo.lock")).unwrap();
    let syntax = "[[package]]
name = \"syntax\"
version = \"0.1.0\"
";
    let with_dependencies = format!(
        "[[package]]\nname = \"syntax\"\nversion = \"0.1.0\"\ndependencies = [\"{}\", \"{}\"]\n",
        planted::KERNEL_LEXER,
        planted::KERNEL_ESCAPER
    );
    tree.write("Cargo.lock", &lock.replace(syntax, &with_dependencies));
}

#[test]
fn metadata_ignores_toolchain_execution_overrides() {
    assert_metadata_ignores_toolchain_execution_overrides();
}

fn assert_metadata_ignores_toolchain_execution_overrides() {
    let tree = clean();
    write_executable(&tree, "evil-rustc", "rustc-ran");
    write_executable(&tree, "evil-wrapper", "wrapper-ran");
    append(
        &tree,
        ".cargo/config.toml",
        &format!(
            "[build]\nrustc = \"{}\"\nrustc-wrapper = \"{}\"\nrustc-workspace-wrapper = \"{}\"\n",
            tree.path().join("evil-rustc").display(),
            tree.path().join("evil-wrapper").display(),
            tree.path().join("evil-wrapper").display()
        ),
    );
    let report = scan(tree.path()).unwrap();
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(!tree.path().join("rustc-ran").exists());
    assert!(!tree.path().join("wrapper-ran").exists());
}

#[test]
fn an_optional_locked_dependency_is_part_of_the_inventory() {
    assert_an_optional_locked_dependency_is_part_of_the_inventory();
}

fn assert_an_optional_locked_dependency_is_part_of_the_inventory() {
    let tree = clean();
    let path = "crates/receipt/Cargo.toml";
    let manifest = std::fs::read_to_string(tree.path().join(path)).unwrap();
    tree.write(
        path,
        &manifest.replace(
            "serde = \"1\"",
            "serde = { version = \"1\", optional = true }",
        ),
    );
    assert_eq!(rules(&tree), Vec::<&str>::new());
}

#[test]
fn an_extra_authorized_row_fails_the_exact_inventory() {
    assert_an_extra_authorized_row_fails_the_exact_inventory();
}

fn assert_an_extra_authorized_row_fails_the_exact_inventory() {
    let tree = clean();
    append(
        &tree,
        "CONSTRAINTS.md",
        "| `not-in-lock` | 0.0.0 | MIT | `def` | D53 |\n",
    );
    assert_eq!(rules(&tree), ["authorized packages"]);
}

#[test]
fn a_duplicate_authorized_key_is_a_tool_error() {
    assert_a_duplicate_authorized_key_is_a_tool_error();
}

fn assert_a_duplicate_authorized_key_is_a_tool_error() {
    let tree = clean();
    append(
        &tree,
        "CONSTRAINTS.md",
        "| `serde` | 1.0.0 | MIT | `0123456789012345678901234567890123456789012345678901234567890123` | D53 |
",
    );
    assert_eq!(code(&tree), 2);
}

#[test]
fn an_authorized_lock_package_absent_from_metadata_fails_the_exact_inventory() {
    assert_an_authorized_lock_package_absent_from_metadata_fails_the_exact_inventory();
}

fn assert_an_authorized_lock_package_absent_from_metadata_fails_the_exact_inventory() {
    let package = "[[package]]\nname = \"unresolved\"\nversion = \"1.0.0\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"def\"\n";
    let tree = clean();
    append(&tree, "Cargo.lock", package);
    append(
        &tree,
        "CONSTRAINTS.md",
        "| `unresolved` | 1.0.0 | MIT | `def` | D53 |\n",
    );
    assert_eq!(rules(&tree), ["authorized packages"]);
}

#[test]
fn a_corpus_only_package_is_not_authorized() {
    assert_a_corpus_only_package_is_not_authorized();
}

fn assert_a_corpus_only_package_is_not_authorized() {
    let package = "[[package]]\nname = \"corpus-only\"\nversion = \"1.0.0\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"def\"\n";
    let tree = clean();
    tree.write("crates/gate/corpus/x/Cargo.lock", package);
    tree.write(
        "docs/preflight-s0.md",
        "## Corpus resolution\n\n| crate | version | licence | SHA-256 |\n|---|---|---|---|\n\
         | `corpus-only` | 1.0.0 | MIT | `def` |\n",
    );
    assert_eq!(rules(&tree), Vec::<&str>::new());
    append(&tree, "Cargo.lock", package);
    assert!(rules(&tree).contains(&"authorized packages"));
}
