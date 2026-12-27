//! Session source digest enumeration, output filename discovery and aborted output cleanup.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use instance::callback::{SourceDigest, VerifyRequest};
use receipt::digest::Digest;
use rustc_hir::def_id::{CrateNum, LOCAL_CRATE};
use rustc_middle::middle::dependency_format::{DependencyList, Linkage};
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_session::config::{OutFileName, OutputFilenames, OutputType};
use rustc_session::filesearch;
use rustc_session::output::{filename_for_metadata, out_filename};
use rustc_span::{FileName, Symbol};

use super::ProductAbort;
use crate::entry::{CallbackReply, HostCallbacks};

/// Registers expected unit outputs with `host` when no `ProductCode` codegen runs.
///
/// # Errors
///
/// Returns `Err(ProductAbort)` if the callback rejects registration.
pub fn register_unit_outputs_only(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
) -> Result<(), ProductAbort> {
    let req = VerifyRequest::UnitCapabilities {
        capabilities: Vec::new(),
        outputs: encoded_output_paths(tcx),
        created_outputs: encoded_created_output_paths(tcx),
        standard_library: linked_standard_library_rlibs(tcx),
    };
    match host.verify(&req.encode_bytes()) {
        CallbackReply::Ok(_) => Ok(()),
        CallbackReply::Refuse(_) | CallbackReply::Error => Err(ProductAbort),
    }
}

/// Removes only attempt-owned files written before `after_analysis` aborted the unit.
pub fn remove_aborted_outputs(tcx: TyCtxt<'_>) {
    for path in aborted_output_paths(tcx) {
        let _ = fs::remove_file(path);
    }
}

/// Sorted prebuilt standard-library `.rlib` names actually linked by this unit, when linking runs.
pub(super) fn linked_standard_library_rlibs(tcx: TyCtxt<'_>) -> Option<Vec<String>> {
    if !tcx.sess.opts.output_types.should_link() {
        return None;
    }
    let sysroot_lib = filesearch::make_target_lib_path(
        tcx.sess.opts.sysroot.path(),
        tcx.sess.opts.target_triple.tuple(),
    );
    let sysroot_lib = sysroot_lib.canonicalize().unwrap_or(sysroot_lib);
    let (used_crates, compiler_builtins) = linked_crate_order(tcx);
    let profiler_runtime = tcx
        .crates(())
        .iter()
        .copied()
        .find(|&cnum| tcx.is_profiler_runtime(cnum));
    let formats = tcx.dependency_formats(());
    let mut names = BTreeSet::new();
    for &crate_type in tcx.crate_types() {
        let Some(format) = formats.get(&crate_type) else {
            continue;
        };
        names.extend(used_crates.iter().filter_map(|&cnum| {
            linked_stdlib_archive_name(
                tcx,
                format,
                cnum,
                compiler_builtins == Some(cnum) || profiler_runtime == Some(cnum),
                &sysroot_lib,
            )
        }));
    }
    Some(names.into_iter().collect())
}

fn linked_stdlib_archive_name(
    tcx: TyCtxt<'_>,
    format: &DependencyList,
    cnum: CrateNum,
    forced_runtime: bool,
    sysroot_lib: &Path,
) -> Option<String> {
    let linkage = format.get(cnum).copied().unwrap_or(Linkage::NotLinked);
    let linked_static = linkage == Linkage::Static
        || (matches!(linkage, Linkage::IncludedFromDylib | Linkage::NotLinked) && forced_runtime);
    if !linked_static {
        return None;
    }
    let path = tcx.used_crate_source(cnum).rlib.as_ref()?;
    let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
    if !canonical.starts_with(sysroot_lib) {
        return None;
    }
    path.file_name()?.to_str().map(str::to_owned)
}

fn linked_crate_order(
    tcx: TyCtxt<'_>,
) -> (
    Vec<rustc_hir::def_id::CrateNum>,
    Option<rustc_hir::def_id::CrateNum>,
) {
    let mut compiler_builtins = None;
    let mut used_crates: Vec<_> = tcx
        .postorder_cnums(())
        .iter()
        .rev()
        .copied()
        .filter(|&cnum| {
            let linked = !tcx.crate_dep_kind(cnum).macros_only();
            if linked && tcx.is_compiler_builtins(cnum) {
                compiler_builtins = Some(cnum);
                return false;
            }
            linked
        })
        .collect();
    used_crates.extend(compiler_builtins);
    (used_crates, compiler_builtins)
}

pub(super) fn session_sources(sess: &Session) -> Vec<SourceDigest> {
    let cwd = platform::process::working_directory().unwrap_or_default();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for sf in sess.source_map().files().iter() {
        if let Some(record) = read_source_digest(&sf.name, &cwd, &mut seen) {
            out.push(record);
        }
    }
    out
}

fn read_source_digest(
    name: &FileName,
    cwd: &Path,
    seen: &mut BTreeSet<Vec<u8>>,
) -> Option<SourceDigest> {
    let FileName::Real(real) = name else {
        return None;
    };
    let local = real.local_path()?;
    let resolved = if local.is_relative() {
        cwd.join(local)
    } else {
        local.to_path_buf()
    };
    if is_secret_path(&resolved) {
        return None;
    }
    let encoded = platform::fs::encode_path(&resolved);
    if !seen.insert(encoded.clone()) {
        return None;
    }
    let bytes = fs::read(&resolved).ok()?;
    Some(SourceDigest {
        path: encoded,
        digest: Digest::of(&bytes).to_hex(),
    })
}

fn is_secret_path(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    let ext = path.extension();
    name.starts_with(".env") || ext.is_some_and(|e| e == "pem" || e == "key")
}

pub(super) fn encoded_output_paths(tcx: TyCtxt<'_>) -> Vec<Vec<u8>> {
    unit_output_paths(tcx)
        .iter()
        .map(|path| platform::fs::encode_path(path))
        .collect()
}

pub(super) fn encoded_created_output_paths(tcx: TyCtxt<'_>) -> Vec<Vec<u8>> {
    aborted_output_paths(tcx)
        .iter()
        .map(|path| platform::fs::encode_path(path))
        .collect()
}

fn aborted_output_paths(tcx: TyCtxt<'_>) -> Vec<PathBuf> {
    let outputs = tcx.output_filenames(());
    let mut set = BTreeSet::new();
    for (&kind, explicit) in outputs.outputs.iter() {
        if kind == OutputType::DepInfo {
            let candidate = explicit
                .clone()
                .unwrap_or_else(|| outputs.path(OutputType::DepInfo));
            insert_real_path(candidate, &mut set);
        }
    }
    set.into_iter().collect()
}

fn unit_output_paths(tcx: TyCtxt<'_>) -> Vec<PathBuf> {
    let outputs = tcx.output_filenames(());
    let crate_name = tcx.crate_name(LOCAL_CRATE);
    let mut set = BTreeSet::new();
    for (&kind, explicit) in outputs.outputs.iter() {
        collect_kind_outputs(tcx, outputs, crate_name, kind, explicit.as_ref(), &mut set);
    }
    set.into_iter().collect()
}

fn collect_kind_outputs(
    tcx: TyCtxt<'_>,
    outputs: &OutputFilenames,
    crate_name: Symbol,
    kind: OutputType,
    explicit: Option<&OutFileName>,
    set: &mut BTreeSet<PathBuf>,
) {
    match kind {
        OutputType::Exe => collect_exe_outputs(tcx, outputs, crate_name, set),
        OutputType::Metadata => insert_real_path(filename_for_metadata(tcx.sess, outputs), set),
        other => {
            let candidate = explicit.cloned().unwrap_or_else(|| outputs.path(other));
            insert_real_path(candidate, set);
        }
    }
}

fn collect_exe_outputs(
    tcx: TyCtxt<'_>,
    outputs: &OutputFilenames,
    crate_name: Symbol,
    set: &mut BTreeSet<PathBuf>,
) {
    for &crate_type in tcx.crate_types() {
        insert_exe_path(
            tcx,
            out_filename(tcx.sess, crate_type, outputs, crate_name),
            set,
        );
    }
}

fn insert_exe_path(tcx: TyCtxt<'_>, name: OutFileName, set: &mut BTreeSet<PathBuf>) {
    let OutFileName::Real(path) = name else {
        return;
    };
    if let Some(sidecar) = emscripten_wasm_sidecar(&path, tcx.sess.target.os.desc_symbol().as_str())
    {
        set.insert(sidecar);
    }
    set.insert(path);
}

fn emscripten_wasm_sidecar(path: &Path, target_os: &str) -> Option<PathBuf> {
    (target_os == "emscripten" && path.extension().is_some_and(|extension| extension == "js"))
        .then(|| path.with_extension("wasm"))
}

fn insert_real_path(name: OutFileName, set: &mut BTreeSet<PathBuf>) {
    if let OutFileName::Real(path) = name {
        set.insert(path);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::emscripten_wasm_sidecar;

    #[test]
    fn emscripten_executables_register_their_wasm_sidecar() {
        check_emscripten_executables_register_their_wasm_sidecar();
    }

    fn check_emscripten_executables_register_their_wasm_sidecar() {
        assert_eq!(
            emscripten_wasm_sidecar(Path::new("target/debug/probe.js"), "emscripten"),
            Some(PathBuf::from("target/debug/probe.wasm"))
        );
        assert_eq!(
            emscripten_wasm_sidecar(Path::new("target/debug/probe.js"), "wasip1"),
            None
        );
        assert_eq!(
            emscripten_wasm_sidecar(Path::new("target/debug/probe"), "emscripten"),
            None
        );
    }
}
