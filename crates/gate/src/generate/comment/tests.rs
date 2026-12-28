//! The `.comment` classification of real compiled objects and archives.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Comment, comment};
use crate::fixture::Scratch;

fn run(mut command: Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn directory(scratch: &Scratch, name: &str) -> PathBuf {
    let path = scratch.path().join(name);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn copy(from: &Path, to: &Path) -> PathBuf {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(from, to).unwrap();
    to.to_path_buf()
}

fn source(scratch: &Scratch) -> PathBuf {
    scratch.write("build/sample.rs", "pub fn value() -> u32 {\n    1\n}\n");
    scratch.path().join("build/sample.rs")
}

fn rustc() -> PathBuf {
    platform::artifact::toolchain_executable(&crate::pin::toolchain().unwrap(), "rustc")
}

fn pair(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let source = source(scratch);
    let marked = scratch.path().join("build/marked.o");
    let mut compile = Command::new(rustc());
    compile
        .args([
            "--crate-name",
            "sample",
            "--crate-type",
            "lib",
            "--edition",
            "2024",
        ])
        .arg(format!("--emit=obj={}", marked.display()))
        .current_dir(scratch.path().join("build"))
        .arg(&source);
    run(compile);
    let product = copy(&marked, &scratch.path().join("build/product.o"));
    let mut strip = Command::new("objcopy");
    strip.args(["-R", ".comment"]).arg(&product);
    run(strip);
    (marked, product)
}

fn wrappers(scratch: &Scratch, marked: &Path) -> Vec<PathBuf> {
    ["lib.rmeta", "lib.rmeta-link"]
        .into_iter()
        .map(|name| copy(marked, &scratch.path().join("build").join(name)))
        .collect()
}

fn packed(scratch: &Scratch, folder: &str, name: &str, members: &[PathBuf]) -> PathBuf {
    let archive = directory(scratch, folder).join(name);
    let mut pack = Command::new("ar");
    pack.arg("rcs").arg(&archive);
    for member in members {
        pack.arg(member);
    }
    run(pack);
    archive
}

fn reference_rlib(scratch: &Scratch, folder: &str) -> PathBuf {
    let source = source(scratch);
    let built = scratch.path().join("build/libsample.rlib");
    let mut compile = Command::new(rustc());
    compile
        .args([
            "--crate-name",
            "sample",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
        ])
        .arg("-o")
        .arg(&built)
        .current_dir(scratch.path().join("build"))
        .arg(&source);
    run(compile);
    copy(&built, &directory(scratch, folder).join("libsample.rlib"))
}

fn without_objects(archive: &Path) {
    let listing = Command::new("ar").arg("t").arg(archive).output().unwrap();
    assert!(
        listing.status.success(),
        "{}",
        String::from_utf8_lossy(&listing.stderr)
    );
    let members = String::from_utf8(listing.stdout).unwrap();
    let objects: Vec<_> = members
        .lines()
        .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "o"))
        .collect();
    assert!(!objects.is_empty(), "{members}");
    let mut delete = Command::new("ar");
    delete.arg("d").arg(archive).args(objects);
    run(delete);
}

#[test]
fn a_stripped_object_is_product() {
    check_a_stripped_object_is_product();
}

fn check_a_stripped_object_is_product() {
    let scratch = Scratch::new();
    let (_, product) = pair(&scratch);
    let out = directory(&scratch, "out");
    copy(&product, &out.join("sample.o"));
    assert_eq!(comment(&out).unwrap(), Comment::Product);
}

#[test]
fn a_marked_object_is_reference() {
    check_a_marked_object_is_reference();
}

fn check_a_marked_object_is_reference() {
    let scratch = Scratch::new();
    let (marked, _) = pair(&scratch);
    let out = directory(&scratch, "out");
    copy(&marked, &out.join("sample.o"));
    assert_eq!(comment(&out).unwrap(), Comment::Reference);
}

#[test]
fn a_reference_rlib_with_wrappers_is_reference() {
    check_a_reference_rlib_with_wrappers_is_reference();
}

fn check_a_reference_rlib_with_wrappers_is_reference() {
    let scratch = Scratch::new();
    reference_rlib(&scratch, "out");
    assert_eq!(
        comment(&scratch.path().join("out")).unwrap(),
        Comment::Reference
    );
}

#[test]
fn a_product_rlib_is_product() {
    check_a_product_rlib_is_product();
}

fn check_a_product_rlib_is_product() {
    let scratch = Scratch::new();
    let (marked, product) = pair(&scratch);
    let mut members = vec![product];
    members.extend(wrappers(&scratch, &marked));
    packed(&scratch, "out", "libsample.rlib", &members);
    assert_eq!(
        comment(&scratch.path().join("out")).unwrap(),
        Comment::Product
    );
}

#[test]
fn a_metadata_only_rlib_beside_a_product_object_is_denied() {
    check_a_metadata_only_rlib_beside_a_product_object_is_denied();
}

fn check_a_metadata_only_rlib_beside_a_product_object_is_denied() {
    let scratch = Scratch::new();
    let (_, product) = pair(&scratch);
    let archive = reference_rlib(&scratch, "out");
    without_objects(&archive);
    copy(&product, &scratch.path().join("out/sample.o"));
    assert!(comment(&scratch.path().join("out")).is_err());
}

#[test]
fn a_metadata_only_rlib_alone_is_denied() {
    check_a_metadata_only_rlib_alone_is_denied();
}

fn check_a_metadata_only_rlib_alone_is_denied() {
    let scratch = Scratch::new();
    let archive = reference_rlib(&scratch, "out");
    without_objects(&archive);
    assert!(comment(&scratch.path().join("out")).is_err());
}

#[test]
fn mixed_loose_objects_are_denied() {
    check_mixed_loose_objects_are_denied();
}

fn check_mixed_loose_objects_are_denied() {
    let scratch = Scratch::new();
    let (marked, product) = pair(&scratch);
    let out = directory(&scratch, "out");
    copy(&marked, &out.join("marked.o"));
    copy(&product, &out.join("product.o"));
    assert!(comment(&out).is_err());
}

#[test]
fn mixed_archive_members_are_denied() {
    check_mixed_archive_members_are_denied();
}

fn check_mixed_archive_members_are_denied() {
    let scratch = Scratch::new();
    let (marked, product) = pair(&scratch);
    let marked_member = copy(&marked, &scratch.path().join("build/a.o"));
    let mut members = vec![marked_member, product];
    members.extend(wrappers(&scratch, &marked));
    packed(&scratch, "out", "libsample.rlib", &members);
    assert!(comment(&scratch.path().join("out")).is_err());
}

#[test]
fn an_empty_directory_is_denied() {
    check_an_empty_directory_is_denied();
}

fn check_an_empty_directory_is_denied() {
    let scratch = Scratch::new();
    let out = directory(&scratch, "out");
    assert!(comment(&out).is_err());
}

#[test]
fn a_malformed_object_is_denied() {
    check_a_malformed_object_is_denied();
}

fn check_a_malformed_object_is_denied() {
    let scratch = Scratch::new();
    let out = directory(&scratch, "out");
    std::fs::write(out.join("bad.o"), b"not an object\n").unwrap();
    assert!(comment(&out).is_err());
}

#[test]
fn parenthesized_names_classify() {
    check_parenthesized_names_classify();
}

fn check_parenthesized_names_classify() {
    let scratch = Scratch::new();
    let (marked, product) = pair(&scratch);
    let plain = copy(&marked, &scratch.path().join("build/plain(1).o"));
    let mut members = vec![plain];
    members.extend(wrappers(&scratch, &marked));
    packed(&scratch, "reference", "libfoo(1).rlib", &members);
    assert_eq!(
        comment(&scratch.path().join("reference")).unwrap(),
        Comment::Reference
    );
    let out = directory(&scratch, "product");
    copy(&product, &out.join("plain(2).o"));
    assert_eq!(comment(&out).unwrap(), Comment::Product);
}
