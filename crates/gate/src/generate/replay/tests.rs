use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::record::{encode_os, is_probe, scan_paths};
use super::redirect::{ReplayMap, redirect_args, redirect_env};

fn encode_args(items: &[&str]) -> Vec<Vec<u8>> {
    items
        .iter()
        .map(|item| encode_os(OsStr::new(item)))
        .collect()
}

#[test]
fn probe_invocations_are_excluded_from_recording() {
    check_probe_invocations_are_excluded();
}

fn check_probe_invocations_are_excluded() {
    assert!(is_probe(&[]));
    assert!(is_probe(&[OsString::from("-vV")]));
    assert!(is_probe(&[
        OsString::from("--crate-name"),
        OsString::from("___"),
        OsString::from("--print=file-names"),
    ]));
    assert!(!is_probe(&[
        OsString::from("--crate-name"),
        OsString::from("demo"),
        OsString::from("src/lib.rs"),
    ]));
}

#[test]
fn scan_paths_collects_inputs_and_output_flags() {
    check_scan_paths();
}

fn check_scan_paths() {
    let args = vec![
        OsString::from("--crate-name"),
        OsString::from("demo"),
        OsString::from("src/lib.rs"),
        OsString::from("--out-dir"),
        OsString::from("/orig/deps"),
        OsString::from("--extern"),
        OsString::from("helper=/orig/deps/libhelper.rlib"),
        OsString::from("-L"),
        OsString::from("dependency=/orig/deps"),
    ];
    let scanned = scan_paths(&args);
    assert_eq!(scanned.out_dir, Some(encode_os(OsStr::new("/orig/deps"))));
    assert_eq!(scanned.explicit_out, None);
    assert_eq!(scanned.inputs.len(), 3);
}

#[test]
fn redirect_args_rewrites_outputs_predecessors_and_incremental_while_preserving_externals() {
    check_redirect_args();
}

fn check_redirect_args() {
    let mut map = ReplayMap::default();
    map.add_dir(PathBuf::from("/ref/deps"), PathBuf::from("/priv/unit_0"));
    map.add_dir(PathBuf::from("/ref/deps"), PathBuf::from("/priv/unit_1"));
    map.files.insert(
        PathBuf::from("/ref/deps/libhelper.rlib"),
        PathBuf::from("/priv/unit_1/libhelper.rlib"),
    );
    let raw = encode_args(&[
        "--crate-name",
        "demo",
        "--out-dir",
        "/ref/out",
        "-C",
        "incremental=/ref/inc",
        "--emit=dep-info,link=/ref/out/demo",
        "--extern",
        "helper=/ref/deps/libhelper.rlib",
        "--extern",
        "extdep=/ref/deps/libextdep.rlib",
        "--extern=ext=/vendor/deps/libext.rlib",
        "-L",
        "dependency=/ref/deps",
        "-Lnative=/vendor/native",
    ]);
    let priv_dir = Path::new("/priv/unit_2");
    let (rewritten, needs_codegen) = redirect_args(&raw, priv_dir, &map).unwrap();
    assert!(needs_codegen);
    assert_redirected_args(rewritten, priv_dir);
}

fn assert_redirected_args(rewritten: Vec<OsString>, priv_dir: &Path) {
    let inc = format!("incremental={}", priv_dir.join("incremental").display());
    let emit = format!("--emit=dep-info,link={}", priv_dir.join("demo").display());
    let strings: Vec<String> = rewritten
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        strings,
        vec![
            "--crate-name",
            "demo",
            "--out-dir",
            "/priv/unit_2",
            "-C",
            &inc,
            &emit,
            "--extern",
            "helper=/priv/unit_1/libhelper.rlib",
            "--extern",
            "extdep=/ref/deps/libextdep.rlib",
            "--extern=ext=/vendor/deps/libext.rlib",
            "-L",
            "dependency=/priv/unit_0",
            "-L",
            "dependency=/priv/unit_1",
            "-L",
            "dependency=/ref/deps",
            "-Lnative=/vendor/native",
        ]
    );
}

#[test]
fn metadata_only_emit_disables_object_comment_requirement_and_env_remaps_cargo_bin_exe() {
    check_metadata_emit_and_env_remap();
}

fn check_metadata_emit_and_env_remap() {
    let mut map = ReplayMap::default();
    map.files.insert(
        PathBuf::from("/ref/debug/demo"),
        PathBuf::from("/priv/unit_2/demo"),
    );
    let raw = encode_args(&["--emit=dep-info,metadata", "--out-dir=/ref/out"]);
    let (rewritten, needs_codegen) = redirect_args(&raw, Path::new("/priv/u"), &map).unwrap();
    assert!(!needs_codegen);
    assert_eq!(rewritten[1], OsString::from("--out-dir=/priv/u"));

    let raw_env = vec![
        (
            encode_os(OsStr::new("CARGO_BIN_EXE_demo")),
            encode_os(OsStr::new("/ref/debug/demo")),
        ),
        (
            encode_os(OsStr::new("CARGO_PKG_NAME")),
            encode_os(OsStr::new("demo")),
        ),
    ];
    let env = redirect_env(&raw_env, &map).unwrap();
    assert_eq!(
        env,
        vec![
            (
                OsString::from("CARGO_BIN_EXE_demo"),
                OsString::from("/priv/unit_2/demo"),
            ),
            (OsString::from("CARGO_PKG_NAME"), OsString::from("demo")),
        ]
    );
}
