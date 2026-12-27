//! Pinned Rust 1.101.0 `--print link-args` discovery of linked standard-library `.rlib` archives (D3, D9).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cargo::REMOVED_VARIABLES;
use crate::role::unit_args;

static PROBE_NONCE: AtomicU64 = AtomicU64::new(0);

pub(super) fn query_linked_stdlib(args: &[OsString], cwd: &Path) -> Option<Vec<String>> {
    if !produces_linked_output(args) {
        return None;
    }
    let sysroot = unit_args::sysroot_dir(args).unwrap_or_else(platform::host::pin_directory);
    let target = unit_args::target_triple(args);
    let lib_dir = platform::artifact::target_library_dir(&sysroot, &target);
    let compiler = platform::artifact::toolchain_executable(&sysroot, "rustc");
    if !compiler.is_file() {
        return None;
    }
    let scratch = create_probe_dir()?;
    let stdout = run_link_args_probe(&compiler, args, cwd, &scratch);
    let _ = fs::remove_dir_all(&scratch);
    let text = String::from_utf8(stdout?).ok()?;
    extract_stdlib_rlibs(&text, &lib_dir, &target)
}

fn produces_linked_output(args: &[OsString]) -> bool {
    if !unit_args::links_artifact(args) {
        return false;
    }
    if unit_args::has_test_harness_flag(args) {
        return true;
    }
    let types = unit_args::crate_types(args);
    types.is_empty() || types.iter().any(|kind| !matches!(kind.as_str(), "lib" | "rlib"))
}

fn create_probe_dir() -> Option<PathBuf> {
    let base = platform::fs::temporary_root().ok()?;
    let pid = platform::process::current_process_id();
    for _ in 0..64 {
        let seq = PROBE_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("crabinary-link-probe-{pid}-{seq}"));
        if fs::create_dir(&dir).is_ok() {
            return Some(dir);
        }
    }
    None
}

fn run_link_args_probe(
    compiler: &Path,
    args: &[OsString],
    cwd: &Path,
    scratch: &Path,
) -> Option<Vec<u8>> {
    let probe_args = build_probe_args(args, scratch);
    let mut cmd = Command::new(compiler);
    cmd.current_dir(cwd)
        .args(probe_args)
        .env_remove("CRABINARY_ROLE")
        .env_remove("CRABINARY_RECEIPTS")
        .env_remove("CRABINARY_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    let out = cmd.output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn build_probe_args(args: &[OsString], scratch: &Path) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len() + 8);
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        append_filtered_probe_arg(arg, &mut iter, &mut out);
    }
    out.push(OsString::from("--emit=link"));
    out.push(OsString::from("-C"));
    out.push(OsString::from("opt-level=0"));
    out.push(OsString::from("-C"));
    out.push(OsString::from("debuginfo=0"));
    out.push(OsString::from("--out-dir"));
    out.push(scratch.as_os_str().to_os_string());
    out.push(OsString::from("--print"));
    out.push(OsString::from("link-args"));
    out
}

fn append_filtered_probe_arg<'a>(
    arg: &OsString,
    iter: &mut impl Iterator<Item = &'a OsString>,
    out: &mut Vec<OsString>,
) {
    let Some(text) = arg.to_str() else {
        out.push(arg.clone());
        return;
    };
    if skips_next_probe_value(text) {
        let _ = iter.next();
        return;
    }
    if is_stripped_inline_probe_flag(text) {
        return;
    }
    if let Some(opt) = unit_args::step_codegen_arg(text, iter) {
        if !is_overridden_codegen_opt(&opt) {
            out.push(OsString::from("-C"));
            out.push(OsString::from(opt));
        }
        return;
    }
    out.push(arg.clone());
}

fn skips_next_probe_value(text: &str) -> bool {
    matches!(
        text,
        "--out-dir" | "-o" | "--emit" | "--error-format" | "--json"
    )
}

fn is_stripped_inline_probe_flag(text: &str) -> bool {
    text == "-g"
        || text.starts_with("--out-dir=")
        || text.starts_with("--emit=")
        || text.starts_with("--error-format=")
        || text.starts_with("--json=")
        || (text.starts_with("-o") && text.len() > 2 && !text.starts_with("--"))
}

fn is_overridden_codegen_opt(opt: &str) -> bool {
    opt.starts_with("opt-level")
        || opt.starts_with("debuginfo")
        || opt.starts_with("lto")
        || opt.starts_with("incremental")
        || opt.starts_with("save-temps")
}

fn extract_stdlib_rlibs(text: &str, lib_dir: &Path, target: &str) -> Option<Vec<String>> {
    let canon_lib = lib_dir.canonicalize().ok();
    let suffix = Path::new("rustlib").join(target).join("lib");
    let mut rlibs = BTreeSet::new();
    for token in candidate_link_tokens(text) {
        if let Some(name) = matching_stdlib_rlib_name(token, lib_dir, canon_lib.as_deref(), &suffix)
        {
            rlibs.insert(name);
        }
    }
    (!rlibs.is_empty()).then(|| rlibs.into_iter().collect())
}

fn candidate_link_tokens(text: &str) -> Vec<&str> {
    if text.contains('"') {
        text.split('"').collect()
    } else {
        text.split_whitespace().collect()
    }
}

fn matching_stdlib_rlib_name(
    token: &str,
    lib_dir: &Path,
    canon_lib: Option<&Path>,
    suffix: &Path,
) -> Option<String> {
    let path = Path::new(token);
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rlib"))
    {
        return None;
    }
    let parent = path.parent()?;
    let in_sysroot = parent == lib_dir
        || parent.ends_with(suffix)
        || (canon_lib.is_some() && parent.canonicalize().ok().as_deref() == canon_lib);
    if !in_sysroot {
        return None;
    }
    path.file_name()?.to_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::extract_stdlib_rlibs;

    fn check_extract_stdlib_rlibs_keeps_only_linked_sysroot_archives() {
        let lib_dir = Path::new("/pin/lib/rustlib/x86_64-unknown-linux-gnu/lib");
        let line = concat!(
            "\"cc\" \"/ws/target/debug/deps/libhelper-111.rlib\" ",
            "\"/pin/lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd-222.rlib\" ",
            "\"/pin/lib/rustlib/x86_64-unknown-linux-gnu/lib/libcore-333.rlib\""
        );
        let found = extract_stdlib_rlibs(line, lib_dir, "x86_64-unknown-linux-gnu");
        let expected = vec![
            String::from("libcore-333.rlib"),
            String::from("libstd-222.rlib"),
        ];
        assert_eq!(found, Some(expected));
    }

    #[test]
    fn extract_stdlib_rlibs_keeps_only_linked_sysroot_archives() {
        check_extract_stdlib_rlibs_keeps_only_linked_sysroot_archives();
    }
}
