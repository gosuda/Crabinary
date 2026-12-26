//! Session source digest enumeration, output filename discovery and aborted output cleanup.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use instance::callback::{SourceDigest, VerifyRequest};
use receipt::digest::Digest;
use rustc_hir::def_id::LOCAL_CRATE;
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_session::config::{OutFileName, OutputFilenames, OutputType};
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
        insert_real_path(out_filename(tcx.sess, crate_type, outputs, crate_name), set);
    }
}

fn insert_real_path(name: OutFileName, set: &mut BTreeSet<PathBuf>) {
    if let OutFileName::Real(path) = name {
        set.insert(path);
    }
}
