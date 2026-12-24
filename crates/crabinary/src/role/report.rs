//! Canonical miss report lines and descriptor writes.

use std::ffi::c_int;
use std::io::Write as _;
use std::path::PathBuf;

use receipt::capability::Capability;
use receipt::digest::Digest;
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

pub(super) fn write_report(report_fd: c_int, bytes: &[u8]) -> bool {
    if report_fd < 0 {
        return std::io::stderr().write_all(bytes).is_ok();
    }
    loader::write_descriptor(report_fd, bytes)
}
