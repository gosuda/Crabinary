//! Canonical done, miss, crash and error report lines and descriptor writes.

use std::ffi::c_int;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::Binding;
use receipt::keys::UnitKey;
use serde::Serialize;

use super::loader;

#[derive(Serialize)]
struct SourceLine {
    digest: String,
    path: String,
}

#[derive(Serialize)]
struct MissBody {
    capability: String,
    sources: Vec<SourceLine>,
    unit_key: String,
}

#[derive(Serialize)]
struct MissLine {
    miss: MissBody,
}

#[derive(Serialize)]
struct GrantLine {
    binding: Binding,
    capability: String,
}

#[derive(Serialize)]
struct OutputLine {
    digest: String,
    path: String,
}

#[derive(Serialize)]
struct DoneBody {
    front: String,
    generation: String,
    grants: Vec<GrantLine>,
    outputs: Vec<OutputLine>,
    unit_key: String,
}

#[derive(Serialize)]
struct DoneLine {
    done: DoneBody,
}

#[derive(Serialize)]
struct CrashBody {
    capability: String,
    grants: Vec<GrantLine>,
    stage: String,
    unit_key: String,
}

#[derive(Serialize)]
struct CrashLine {
    crash: CrashBody,
}

#[derive(Serialize)]
struct ErrorBody {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtype: Option<String>,
    unit_key: String,
}

#[derive(Serialize)]
struct ErrorLine {
    error: ErrorBody,
}

pub(super) fn miss_line(
    capability: &Capability,
    sources: &[(PathBuf, Digest)],
    unit_key: UnitKey,
) -> Vec<u8> {
    let sources = sources
        .iter()
        .map(|(path, digest)| SourceLine {
            digest: digest.to_hex(),
            path: path.to_string_lossy().into_owned(),
        })
        .collect();
    let report = MissLine {
        miss: MissBody {
            capability: String::from(capability.clone()),
            sources,
            unit_key: unit_key.digest().to_hex(),
        },
    };
    receipt::canonical::to_line(&report).unwrap_or_default()
}

fn grant_lines(grants: &[(Capability, Binding)]) -> Vec<GrantLine> {
    let mut keyed: Vec<(String, Vec<u8>, Binding)> = grants
        .iter()
        .map(|(capability, binding)| {
            (
                String::from(capability.clone()),
                receipt::canonical::to_vec(binding).unwrap_or_default(),
                binding.clone(),
            )
        })
        .collect();
    keyed.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    keyed.dedup_by(|left, right| left.0 == right.0 && left.1 == right.1);
    keyed
        .into_iter()
        .map(|(capability, _binding_key, binding)| GrantLine {
            binding,
            capability,
        })
        .collect()
}

pub(super) fn done_line(
    front: &str,
    generation: &str,
    grants: &[(Capability, Binding)],
    outputs: &[(PathBuf, Digest)],
    unit_key: UnitKey,
) -> Vec<u8> {
    let outputs = outputs
        .iter()
        .map(|(path, digest)| OutputLine {
            digest: digest.to_hex(),
            path: path.to_string_lossy().into_owned(),
        })
        .collect();
    let report = DoneLine {
        done: DoneBody {
            front: front.to_owned(),
            generation: generation.to_owned(),
            grants: grant_lines(grants),
            outputs,
            unit_key: unit_key.digest().to_hex(),
        },
    };
    receipt::canonical::to_line(&report).unwrap_or_default()
}

pub(super) fn crash_line(
    capability: &Capability,
    stage: &str,
    grants: &[(Capability, Binding)],
    unit_key: UnitKey,
) -> Vec<u8> {
    let report = CrashLine {
        crash: CrashBody {
            capability: String::from(capability.clone()),
            grants: grant_lines(grants),
            stage: stage.to_owned(),
            unit_key: unit_key.digest().to_hex(),
        },
    };
    receipt::canonical::to_line(&report).unwrap_or_default()
}

pub(super) struct ErrorReport<'a> {
    pub(super) name: &'a str,
    pub(super) subtype: Option<&'a str>,
    pub(super) path: Option<&'a Path>,
}

pub(super) fn error_line(report: &ErrorReport<'_>, unit_key: UnitKey) -> Vec<u8> {
    let line = ErrorLine {
        error: ErrorBody {
            name: report.name.to_owned(),
            path: report.path.map(|path| path.to_string_lossy().into_owned()),
            subtype: report.subtype.map(ToOwned::to_owned),
            unit_key: unit_key.digest().to_hex(),
        },
    };
    receipt::canonical::to_line(&line).unwrap_or_default()
}

pub(super) fn write_report(report_fd: c_int, bytes: &[u8]) -> bool {
    if report_fd < 0 {
        return std::io::stderr().write_all(bytes).is_ok();
    }
    loader::write_descriptor(report_fd, bytes)
}
