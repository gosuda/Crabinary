//! Canonical JSON envelope serialization for D51 `CRABINARY_REPORT_FD` and forced stderr reports.

use std::fs;
use std::path::PathBuf;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::Binding;
use receipt::keys::UnitKey;
use serde::Serialize;
use store::CapabilityMiss;

use super::loader::LoadError;

#[derive(Serialize)]
struct PathDigestEntry {
    digest: Digest,
    path: String,
}

#[derive(Serialize)]
struct GrantEntry<'a> {
    binding: &'a Binding,
    capability: &'a Capability,
}

#[derive(Serialize)]
struct DoneEnvelope<'a> {
    done: DoneBody<'a>,
}

#[derive(Serialize)]
struct DoneBody<'a> {
    front: &'static str,
    generation: &'static str,
    grants: Vec<GrantEntry<'a>>,
    outputs: Vec<PathDigestEntry>,
    unit_key: UnitKey,
}

#[derive(Serialize)]
struct MissEnvelope<'a> {
    miss: MissBody<'a>,
}

#[derive(Serialize)]
struct MissBody<'a> {
    capability: &'a Capability,
    sources: Vec<PathDigestEntry>,
    unit_key: UnitKey,
}

#[derive(Serialize)]
struct CrashEnvelope<'a> {
    crash: CrashBody<'a>,
}

#[derive(Serialize)]
struct CrashBody<'a> {
    capability: &'a Capability,
    grants: Vec<GrantEntry<'a>>,
    stage: &'static str,
    unit_key: UnitKey,
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    error: ErrorBody<'a>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtype: Option<&'a str>,
    unit_key: UnitKey,
}

pub(super) fn format_load_error_line(error: &LoadError, unit_key: UnitKey) -> Option<Vec<u8>> {
    let body = match error {
        LoadError::AdapterDamaged(kind) => ErrorBody {
            name: "AdapterDamaged",
            path: None,
            subtype: Some(kind.subtype()),
            unit_key,
        },
        LoadError::StoreWriteFailed(path) => ErrorBody {
            name: "StoreWriteFailed",
            path: Some(path.to_string_lossy().into_owned()),
            subtype: None,
            unit_key,
        },
        LoadError::StoreMissing => ErrorBody {
            name: "StoreWriteFailed",
            path: Some(String::new()),
            subtype: None,
            unit_key,
        },
    };
    canonical::to_line(&ErrorEnvelope { error: body }).ok()
}

pub(super) fn format_named_error_line(
    name: &str,
    path: Option<String>,
    subtype: Option<&str>,
    unit_key: UnitKey,
) -> Option<Vec<u8>> {
    let body = ErrorBody {
        name,
        path,
        subtype,
        unit_key,
    };
    canonical::to_line(&ErrorEnvelope { error: body }).ok()
}

pub(super) enum DoneOutputs<'a> {
    Expected(&'a [PathBuf]),
    Installed(Vec<(PathBuf, Digest)>),
}

pub(super) fn format_done_line(
    lane: u8,
    unit_key: UnitKey,
    used: &[(Capability, Binding)],
    expected_outputs: DoneOutputs<'_>,
) -> Option<Vec<u8>> {
    let grants: Vec<GrantEntry<'_>> = used
        .iter()
        .map(|(capability, binding)| GrantEntry {
            binding,
            capability,
        })
        .collect();
    let mut outputs = match expected_outputs {
        DoneOutputs::Expected(paths) => collect_output_digests(paths)?,
        DoneOutputs::Installed(files) => files
            .into_iter()
            .map(|(path, digest)| PathDigestEntry {
                digest,
                path: path.to_string_lossy().into_owned(),
            })
            .collect(),
    };
    outputs.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
    outputs.dedup_by(|left, right| left.path == right.path);
    let generation = if lane == 0 {
        "ProductCode"
    } else {
        "ReferenceCode"
    };
    let envelope = DoneEnvelope {
        done: DoneBody {
            front: "ReferenceFront",
            generation,
            grants,
            outputs,
            unit_key,
        },
    };
    canonical::to_line(&envelope).ok()
}

pub(super) fn format_miss_line(miss: &CapabilityMiss) -> Option<Vec<u8>> {
    let sources: Vec<PathDigestEntry> = miss
        .sources()
        .iter()
        .map(|(path, digest)| PathDigestEntry {
            digest: *digest,
            path: path.to_string_lossy().into_owned(),
        })
        .collect();
    let envelope = MissEnvelope {
        miss: MissBody {
            capability: miss.capability(),
            sources,
            unit_key: miss.unit_key(),
        },
    };
    canonical::to_line(&envelope).ok()
}

pub(super) fn format_crash_line(
    unit_key: UnitKey,
    capability: &Capability,
    grants: &[(Capability, Binding)],
) -> Option<Vec<u8>> {
    let entries: Vec<GrantEntry<'_>> = grants
        .iter()
        .map(|(cap, binding)| GrantEntry {
            binding,
            capability: cap,
        })
        .collect();
    let envelope = CrashEnvelope {
        crash: CrashBody {
            capability,
            grants: entries,
            stage: "generate",
            unit_key,
        },
    };
    canonical::to_line(&envelope).ok()
}

fn collect_output_digests(paths: &[PathBuf]) -> Option<Vec<PathDigestEntry>> {
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        if !path.is_file() {
            return None;
        }
        let digest = Digest::from_reader(fs::File::open(path).ok()?).ok()?;
        entries.push(PathDigestEntry {
            digest,
            path: path.to_string_lossy().into_owned(),
        });
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use receipt::digest::Digest;
    use receipt::keys::UnitKey;

    use super::{DoneOutputs, format_done_line};

    #[test]
    fn missing_expected_output_rejects_done_report() {
        check_missing_expected_output_rejects_done_report();
    }

    fn check_missing_expected_output_rejects_done_report() {
        let dir = std::env::temp_dir().join(format!("crab-wire-json-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("present.rlib");
        let missing = dir.join("absent.rmeta");
        fs::write(&existing, b"artifact").unwrap();
        let key = UnitKey::new(Digest::of(b"unit"));
        let single = std::slice::from_ref(&existing);
        let pair = [existing.clone(), missing];
        assert!(format_done_line(0, key, &[], DoneOutputs::Expected(single)).is_some());
        assert!(format_done_line(0, key, &[], DoneOutputs::Expected(&pair)).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
