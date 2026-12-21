use super::super::policy::{
    AdmittedPolicy, DEMAND_WINDOW_REQUESTS, DemandEvent, DemandObservation, PublicationCandidate,
    PublicationCost, PublicationQueue, reclaim_ordinary, size_class,
};
use super::super::projection::{
    FORMAT_VERSION, ObjectIdentity, ProjectionKey, ProjectionOrigin, QUERY_KIND, SymbolOwnership,
    SymbolProjection, object_identities,
};
use super::*;
use crate::adapter::{
    ArtifactKind, CodegenPath, ConfigId, DepReadEntry, DepReadKind, FallbackReason, I09Summary,
    I10Summary, ReuseDecision, SealedReadLog, SnapshotHash, TrustGrant, UnitId, WorkspaceTrust,
};
use crate::cache::{
    CachePolicyKind, DepReadResolver, GenerationLease, GenerationManifest, GenerationRequest,
    GenerationStore, MANIFEST_FORMAT_VERSION, PolicySampleLedger, ReadOutcome, StoredArtifactEntry,
    remap_from_logical,
};
use crate::execution::CliCommand;
use crate::lsp::{Json, parse_json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

type Outcome<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn workspace_trust(root: &str) -> WorkspaceTrust {
    WorkspaceTrust::Trusted(TrustGrant::full(PathBuf::from(root)))
}

fn object_key(trust: &WorkspaceTrust, objects: &[(&str, &[u8])]) -> Outcome<ProjectionKey> {
    let mut identities = Vec::with_capacity(objects.len());
    for (path, bytes) in objects {
        identities.push(ObjectIdentity::new(*path, bytes)?);
    }
    let summary = I10Summary {
        ownership_hash: SnapshotHash::hash_bytes(b"unit ownership"),
        linkage_hash: SnapshotHash::hash_bytes(b"unit linkage"),
        ..I10Summary::default()
    };
    Ok(ProjectionKey::new(
        "crabinary-test:execution-1",
        trust,
        SymbolOwnership::from_i10(&summary),
        identities,
    ))
}

fn put_bytes(object: &mut [u8], offset: usize, data: &[u8]) -> bool {
    let Some(end) = offset.checked_add(data.len()) else {
        return false;
    };
    let Some(slot) = object.get_mut(offset..end) else {
        return false;
    };
    slot.copy_from_slice(data);
    true
}

fn write_size(object: &mut [u8], offset: usize, value: usize) -> bool {
    match u64::try_from(value) {
        Ok(len) => put_bytes(object, offset, &len.to_le_bytes()),
        Err(_) => false,
    }
}

fn write_elf_header(object: &mut [u8], section_offset: usize) {
    assert!(put_bytes(object, 0, &[0x7f, b'E', b'L', b'F']));
    assert!(put_bytes(object, 4, &[2]));
    assert!(put_bytes(object, 5, &[1]));
    assert!(put_bytes(object, 6, &[1]));
    assert!(put_bytes(object, 16, &1u16.to_le_bytes()));
    assert!(put_bytes(object, 18, &62u16.to_le_bytes()));
    assert!(put_bytes(object, 20, &1u32.to_le_bytes()));
    assert!(write_size(object, 40, section_offset));
    assert!(put_bytes(object, 52, &64u16.to_le_bytes()));
    assert!(put_bytes(object, 58, &64u16.to_le_bytes()));
    assert!(put_bytes(object, 60, &3u16.to_le_bytes()));
    assert!(put_bytes(object, 62, &0u16.to_le_bytes()));
}

fn write_symtab_section(object: &mut [u8], section: usize, offset: usize, size: usize) {
    assert!(put_bytes(
        object,
        section.saturating_add(4),
        &2u32.to_le_bytes()
    ));
    assert!(write_size(object, section.saturating_add(24), offset));
    assert!(write_size(object, section.saturating_add(32), size));
    assert!(put_bytes(
        object,
        section.saturating_add(40),
        &2u32.to_le_bytes()
    ));
    assert!(put_bytes(
        object,
        section.saturating_add(56),
        &24u64.to_le_bytes()
    ));
}

fn write_strtab_section(object: &mut [u8], section: usize, offset: usize, size: usize) {
    assert!(put_bytes(
        object,
        section.saturating_add(4),
        &3u32.to_le_bytes()
    ));
    assert!(write_size(object, section.saturating_add(24), offset));
    assert!(write_size(object, section.saturating_add(32), size));
}

fn elf_object(symbols: &[(&str, u8, u8, u16)]) -> Vec<u8> {
    assert!(symbols.len() <= 4096);
    let mut strtab = vec![0u8];
    let mut entries = vec![0u8; 24];
    for (name, binding, kind, shndx) in symbols {
        let name_offset = u32::try_from(strtab.len()).unwrap_or(u32::MAX);
        strtab.extend_from_slice(name.as_bytes());
        strtab.push(0);
        let mut entry = [0u8; 24];
        entry[..4].copy_from_slice(&name_offset.to_le_bytes());
        entry[4] = (*binding << 4) | (*kind & 0x0f);
        entry[6..8].copy_from_slice(&shndx.to_le_bytes());
        entries.extend_from_slice(&entry);
    }
    let symtab_offset = 64usize;
    let strtab_offset = symtab_offset.saturating_add(entries.len());
    let section_offset = strtab_offset.saturating_add(strtab.len());
    let symtab_section = section_offset.saturating_add(64);
    let strtab_section = section_offset.saturating_add(128);
    let mut object = vec![0u8; section_offset.saturating_add(3 * 64)];
    assert!(put_bytes(&mut object, symtab_offset, &entries));
    assert!(put_bytes(&mut object, strtab_offset, &strtab));
    write_elf_header(&mut object, section_offset);
    write_symtab_section(&mut object, symtab_section, symtab_offset, entries.len());
    write_strtab_section(&mut object, strtab_section, strtab_offset, strtab.len());
    object
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let raw: [u8; 8] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u64::from_le_bytes(raw))
}

#[test]
fn symbol_projection_produces_sorted_unique_names_from_validated_objects() -> Test {
    assert_eq!(QUERY_KIND, "optional_symbol_names");
    let first = elf_object(&[
        ("zeta", 1, 2, 1),
        ("alpha", 1, 2, 1),
        ("alpha", 1, 2, 1),
        ("local_only", 0, 2, 1),
        ("source.c", 0, 4, 0xfff1),
        ("", 0, 3, 1),
    ]);
    let second = elf_object(&[("beta", 1, 2, 1), ("alpha", 1, 0, 0)]);
    let trust = workspace_trust("/workspace");
    let key = object_key(
        &trust,
        &[
            ("$TARGET/deps/link-0.o", first.as_slice()),
            ("$TARGET/deps/link-1.o", second.as_slice()),
        ],
    )?;
    let projection = SymbolProjection::recompute(&key, &[first.as_slice(), second.as_slice()])?;
    assert_eq!(
        projection
            .names()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["alpha", "beta", "local_only", "zeta"]
    );
    let repeated = SymbolProjection::recompute(&key, &[first.as_slice(), second.as_slice()])?;
    assert_eq!(repeated.as_bytes(), projection.as_bytes());
    assert_eq!(projection.key_digest(), key.digest());
    assert_eq!(
        projection.digest(),
        SnapshotHash::hash_bytes(projection.as_bytes())
    );
    let consumed = SymbolProjection::consume(projection.as_bytes().to_vec(), &key)?;
    assert_eq!(consumed, projection);
    Ok(())
}

#[test]
fn projection_key_binds_object_identities_ownership_tool_format_and_trust() -> Test {
    let bytes = elf_object(&[("alpha", 1, 2, 1)]);
    let trust = workspace_trust("/workspace-a");
    let base = object_key(&trust, &[("$TARGET/a.o", bytes.as_slice())])?;
    let digest = base.digest();
    let tool_changed = ProjectionKey {
        tool: "other-tool".to_owned(),
        ..base.clone()
    };
    assert_ne!(tool_changed.digest(), digest);
    let ownership_changed = ProjectionKey {
        ownership: SymbolOwnership {
            ownership_hash: SnapshotHash::hash_bytes(b"other ownership"),
            ..base.ownership
        },
        ..base.clone()
    };
    assert_ne!(ownership_changed.digest(), digest);
    let linkage_changed = ProjectionKey {
        ownership: SymbolOwnership {
            linkage_hash: SnapshotHash::hash_bytes(b"other linkage"),
            ..base.ownership
        },
        ..base.clone()
    };
    assert_ne!(linkage_changed.digest(), digest);
    let format_changed = ProjectionKey {
        format: FORMAT_VERSION + 1,
        ..base.clone()
    };
    assert_ne!(format_changed.digest(), digest);
    let other_root = object_key(
        &workspace_trust("/workspace-b"),
        &[("$TARGET/a.o", bytes.as_slice())],
    )?;
    assert_ne!(other_root.digest(), digest);
    let restricted = object_key(
        &WorkspaceTrust::Trusted(TrustGrant::with_capabilities(
            PathBuf::from("/workspace-a"),
            TrustGrant::BUILD_SCRIPTS,
        )),
        &[("$TARGET/a.o", bytes.as_slice())],
    )?;
    assert_ne!(restricted.digest(), digest);
    let untrusted = object_key(
        &WorkspaceTrust::Untrusted,
        &[("$TARGET/a.o", bytes.as_slice())],
    )?;
    assert_ne!(untrusted.digest(), digest);
    let renamed = object_key(&trust, &[("$TARGET/b.o", bytes.as_slice())])?;
    assert_ne!(renamed.digest(), digest);
    let other_bytes = elf_object(&[("beta", 1, 2, 1)]);
    let changed_object = object_key(&trust, &[("$TARGET/a.o", other_bytes.as_slice())])?;
    assert_ne!(changed_object.digest(), digest);
    let second = elf_object(&[("gamma", 1, 2, 1)]);
    let ordered = object_key(
        &trust,
        &[
            ("$TARGET/a.o", bytes.as_slice()),
            ("$TARGET/c.o", second.as_slice()),
        ],
    )?;
    let swapped = object_key(
        &trust,
        &[
            ("$TARGET/c.o", second.as_slice()),
            ("$TARGET/a.o", bytes.as_slice()),
        ],
    )?;
    assert_ne!(ordered.digest(), swapped.digest());
    let projection = SymbolProjection::recompute(&base, &[bytes.as_slice()])?;
    assert!(SymbolProjection::consume(projection.as_bytes().to_vec(), &ownership_changed).is_err());
    assert!(SymbolProjection::recompute(&format_changed, &[bytes.as_slice()]).is_err());
    Ok(())
}

#[test]
fn symbol_projection_rejects_unsupported_and_malformed_objects_conservatively() -> Test {
    let trust = workspace_trust("/workspace");
    let valid = elf_object(&[("alpha", 1, 2, 1)]);
    let rejects = |bytes: &[u8]| -> bool {
        let Ok(key) = object_key(&trust, &[("$TARGET/bad.o", bytes)]) else {
            return false;
        };
        SymbolProjection::recompute(&key, &[bytes]).is_err()
    };
    assert!(rejects(b"!<arch>\nnot an elf object"));
    assert!(rejects(&valid[..40]));
    let mut wrong_magic = valid.clone();
    wrong_magic[0] = 0;
    assert!(rejects(&wrong_magic));
    let mut wrong_class = valid.clone();
    wrong_class[4] = 1;
    assert!(rejects(&wrong_class));
    let mut wrong_endian = valid.clone();
    wrong_endian[5] = 2;
    assert!(rejects(&wrong_endian));
    let mut wrong_machine = valid.clone();
    wrong_machine[18..20].copy_from_slice(&3u16.to_le_bytes());
    assert!(rejects(&wrong_machine));
    let mut wrong_type = valid.clone();
    wrong_type[16..18].copy_from_slice(&2u16.to_le_bytes());
    assert!(rejects(&wrong_type));
    let section_table = usize::try_from(read_u64_le(&valid, 40).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "missing section table offset",
        )
    })?)?;
    let mut no_symtab = valid.clone();
    no_symtab[section_table + 68..section_table + 72].copy_from_slice(&1u32.to_le_bytes());
    assert!(rejects(&no_symtab));
    let mut out_of_bounds_name = valid.clone();
    out_of_bounds_name[88..92].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(rejects(&out_of_bounds_name));
    let mut unterminated = valid.clone();
    unterminated[section_table - 1] = b'x';
    assert!(rejects(&unterminated));
    assert!(rejects(&elf_object(&[("bad_binding", 3, 2, 1)])));
    assert!(rejects(&elf_object(&[("bad_type", 1, 7, 1)])));
    assert!(rejects(&elf_object(&[("bad_section", 1, 2, 0xfffd)])));
    let key = object_key(&trust, &[("$TARGET/a.o", valid.as_slice())])?;
    let other = elf_object(&[("alpha", 1, 2, 1), ("beta", 1, 2, 1)]);
    assert!(SymbolProjection::recompute(&key, &[other.as_slice()]).is_err());
    assert!(SymbolProjection::recompute(&key, &[]).is_err());
    let empty_key = ProjectionKey::new("tool", &trust, SymbolOwnership::default(), Vec::new());
    assert!(SymbolProjection::recompute(&empty_key, &[]).is_err());
    Ok(())
}

#[test]
fn symbol_projection_resolve_recomputes_omitted_corrupt_and_mismatched_values() -> Test {
    let object = elf_object(&[("gamma", 1, 2, 1), ("alpha", 1, 2, 0)]);
    let trust = workspace_trust("/workspace");
    let key = object_key(&trust, &[("$TARGET/a.o", object.as_slice())])?;
    let expected = SymbolProjection::recompute(&key, &[object.as_slice()])?;
    let (stored, origin) = SymbolProjection::resolve(
        ReadOutcome::Stored(expected.as_bytes().to_vec()),
        &key,
        &[object.as_slice()],
    )?;
    assert_eq!(origin, ProjectionOrigin::Stored);
    assert_eq!(stored, expected);
    let (omitted, origin) = SymbolProjection::resolve(
        ReadOutcome::IntentionallyOmitted,
        &key,
        &[object.as_slice()],
    )?;
    assert_eq!(origin, ProjectionOrigin::Recomputed);
    assert_eq!(omitted, expected);
    let (incomplete, origin) =
        SymbolProjection::resolve(ReadOutcome::Incomplete, &key, &[object.as_slice()])?;
    assert_eq!(origin, ProjectionOrigin::Recomputed);
    assert_eq!(incomplete, expected);
    let mut corrupt = expected.as_bytes().to_vec();
    if let Some(last) = corrupt.last_mut() {
        *last ^= 0xff;
    }
    let (recovered, origin) =
        SymbolProjection::resolve(ReadOutcome::Stored(corrupt), &key, &[object.as_slice()])?;
    assert_eq!(origin, ProjectionOrigin::RecomputedRejected);
    assert_eq!(recovered, expected);
    let foreign = object_key(
        &workspace_trust("/elsewhere"),
        &[("$TARGET/a.o", object.as_slice())],
    )?;
    let foreign_projection = SymbolProjection::recompute(&foreign, &[object.as_slice()])?;
    let (mismatched, origin) = SymbolProjection::resolve(
        ReadOutcome::Stored(foreign_projection.as_bytes().to_vec()),
        &key,
        &[object.as_slice()],
    )?;
    assert_eq!(origin, ProjectionOrigin::RecomputedRejected);
    assert_eq!(mismatched, expected);
    Ok(())
}

#[test]
fn symbol_projection_empty_object_is_stored_empty_not_omitted() -> Test {
    let object = elf_object(&[]);
    let trust = workspace_trust("/workspace");
    let key = object_key(&trust, &[("$TARGET/empty.o", object.as_slice())])?;
    let projection = SymbolProjection::recompute(&key, &[object.as_slice()])?;
    assert_eq!(projection.names(), Vec::<String>::new().as_slice());
    assert_ne!(projection.as_bytes(), &[] as &[u8]);
    let (resolved, origin) = SymbolProjection::resolve(
        ReadOutcome::Stored(projection.as_bytes().to_vec()),
        &key,
        &[object.as_slice()],
    )?;
    assert_eq!(origin, ProjectionOrigin::Stored);
    assert_eq!(resolved.names(), Vec::<String>::new().as_slice());
    assert_eq!(resolved.as_bytes(), projection.as_bytes());
    let (recomputed, origin) = SymbolProjection::resolve(
        ReadOutcome::IntentionallyOmitted,
        &key,
        &[object.as_slice()],
    )?;
    assert_eq!(origin, ProjectionOrigin::Recomputed);
    assert_eq!(recomputed.as_bytes(), projection.as_bytes());
    Ok(())
}

#[test]
fn symbol_projection_matches_independent_nm_listing_of_compiled_object() -> Test {
    let p = Project::new()?;
    let source = p.0.join("probe.c");
    fs::write(
        &source,
        "extern int probe_external(void);\n\
         __attribute__((weak)) int probe_weak(void) { return 3; }\n\
         static int probe_hidden(int value) { return value + 1; }\n\
         int probe_value = 7;\n\
         int probe_alpha(void) { return probe_hidden(probe_value) + probe_weak() + probe_external(); }\n",
    )?;
    let object = p.0.join("probe.o");
    let compiled = std::process::Command::new("/usr/bin/cc")
        .args([
            "-c",
            "-O0",
            "-fno-asynchronous-unwind-tables",
            "-fno-ident",
            "-o",
        ])
        .arg(&object)
        .arg(&source)
        .status()?;
    assert!(compiled.success());
    let listing = std::process::Command::new("/usr/bin/nm")
        .arg("-P")
        .arg(&object)
        .output()?;
    assert!(listing.status.success());
    let expected: Vec<String> = std::str::from_utf8(&listing.stdout)?
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let bytes = fs::read(&object)?;
    let trust = WorkspaceTrust::Trusted(TrustGrant::full(p.0.clone()));
    let key = object_key(&trust, &[("$WORKSPACE/probe.o", bytes.as_slice())])?;
    let projection = SymbolProjection::recompute(&key, &[bytes.as_slice()])?;
    assert_eq!(projection.names(), expected.as_slice());
    assert!(
        projection
            .names()
            .iter()
            .any(|name| name.as_str() == "probe_external")
    );
    assert!(
        projection
            .names()
            .iter()
            .any(|name| name.as_str() == "probe_hidden")
    );
    Ok(())
}

#[test]
fn object_identities_extract_ordered_mandatory_native_objects() {
    let first = SnapshotHash::hash_bytes(b"first object");
    let second = SnapshotHash::hash_bytes(b"second object");
    let entries = vec![
        StoredArtifactEntry {
            kind: ArtifactKind::Object,
            logical_path: "$TARGET/deps/link-0.o".to_owned(),
            blob_digest: first,
            byte_len: 11,
            mandatory: true,
            optional_omitted: false,
        },
        StoredArtifactEntry {
            kind: ArtifactKind::Rlib,
            logical_path: "$TARGET/deps/libprobe.rlib".to_owned(),
            blob_digest: SnapshotHash::hash_bytes(b"rlib"),
            byte_len: 7,
            mandatory: true,
            optional_omitted: false,
        },
        StoredArtifactEntry {
            kind: ArtifactKind::Object,
            logical_path: "$TARGET/deps/optional.o".to_owned(),
            blob_digest: SnapshotHash::ZERO,
            byte_len: 0,
            mandatory: false,
            optional_omitted: true,
        },
        StoredArtifactEntry {
            kind: ArtifactKind::Object,
            logical_path: "$TARGET/deps/link-1.o".to_owned(),
            blob_digest: second,
            byte_len: 5,
            mandatory: true,
            optional_omitted: false,
        },
    ];
    assert_eq!(
        object_identities(&entries),
        vec![
            ObjectIdentity {
                logical_path: "$TARGET/deps/link-0.o".to_owned(),
                blob_digest: first,
                byte_len: 11,
            },
            ObjectIdentity {
                logical_path: "$TARGET/deps/link-1.o".to_owned(),
                blob_digest: second,
                byte_len: 5,
            },
        ]
    );
}

fn run_public_cli(
    project: &Project,
    store: &Path,
    command: &str,
    args: &[&str],
) -> Outcome<std::process::Output> {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let output = fixture_command(&cli, &project.0)
        .arg(command)
        .args(args)
        .env("CRABINARY_STORE_DIR", store)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORAGE_POLICY", "173")
        .output()?;
    Ok(output)
}

fn exit_code(output: &std::process::Output) -> Outcome<i32> {
    match output.status.code() {
        Some(code) => Ok(code),
        None => Err(std::io::Error::other("process terminated without an exit code").into()),
    }
}

struct CliExplanation {
    stage: String,
    decision: ReuseDecision,
    change_path: Vec<String>,
}

const REUSE_DECISIONS: [(&str, ReuseDecision); 10] = [
    ("CacheHit", ReuseDecision::CacheHit),
    ("EarlyCutoffValidated", ReuseDecision::EarlyCutoffValidated),
    ("SharedActiveTask", ReuseDecision::SharedActiveTask),
    ("RecomputedCacheMiss", ReuseDecision::RecomputedCacheMiss),
    (
        "RecomputedInputChanged",
        ReuseDecision::RecomputedInputChanged,
    ),
    (
        "RecomputedOmittedValue",
        ReuseDecision::RecomputedOmittedValue,
    ),
    (
        "RecomputedCorruptIsolated",
        ReuseDecision::RecomputedCorruptIsolated,
    ),
    (
        "RecomputedConflictIsolated",
        ReuseDecision::RecomputedConflictIsolated,
    ),
    ("RecomputedFallback", ReuseDecision::RecomputedFallback),
    ("RecomputedForced", ReuseDecision::RecomputedForced),
];

fn parse_reuse_decision(text: &str) -> Outcome<ReuseDecision> {
    REUSE_DECISIONS
        .iter()
        .find_map(|(name, decision)| (*name == text).then_some(*decision))
        .ok_or_else(|| std::io::Error::other(format!("unknown reuse decision {text}")).into())
}

fn parse_explanation(line: &str) -> Outcome<CliExplanation> {
    let value =
        parse_json(line).map_err(|err| std::io::Error::other(format!("explain json: {err}")))?;
    let stage = value
        .get("stage")
        .and_then(|item| item.as_str())
        .ok_or_else(|| std::io::Error::other("missing explanation stage"))?
        .to_owned();
    let decision = parse_reuse_decision(
        value
            .get("decision")
            .and_then(|item| item.as_str())
            .ok_or_else(|| std::io::Error::other("missing explanation decision"))?,
    )?;
    let change_path = value
        .get("change_path")
        .and_then(|item| item.as_array())
        .ok_or_else(|| std::io::Error::other("missing explanation change_path"))?
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect();
    Ok(CliExplanation {
        stage,
        decision,
        change_path,
    })
}

fn run_public_cli_explained(
    project: &Project,
    store: &Path,
    command: &str,
    args: &[&str],
) -> Outcome<(i32, Vec<CliExplanation>)> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let explain = project.0.join(format!(
        "explain-{}.jsonl",
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let explain_text = explain.to_string_lossy().into_owned();
    let mut full_args: Vec<&str> = args.to_vec();
    full_args.push("--explain-file");
    full_args.push(&explain_text);
    let output = run_public_cli(project, store, command, &full_args)?;
    let code = exit_code(&output)?;
    let contents = fs::read_to_string(&explain)?;
    let explanations = contents
        .lines()
        .filter(|line| !line.is_empty())
        .map(parse_explanation)
        .collect::<Outcome<Vec<_>>>()?;
    Ok((code, explanations))
}

fn child_test_name(name: &str) -> String {
    let module = module_path!();
    let module = module.strip_prefix("crabinary::").unwrap_or(module);
    let name = name.strip_prefix("crabinary::").unwrap_or(name);
    let name = name.strip_prefix("::").unwrap_or(name);
    let qualified = format!("{module}::");
    if name == module || name.starts_with(&qualified) {
        name.to_owned()
    } else {
        format!("{module}::{name}")
    }
}

fn wait_for_parent_barrier() -> Test {
    let Ok(socket) = std::env::var("CRABINARY_POLICY_TEST_SOCKET") else {
        return Ok(());
    };
    if socket.is_empty() {
        return Ok(());
    }
    let mut stream = UnixStream::connect(PathBuf::from(socket))?;
    stream.write_all(&[1])?;
    let mut ready = [0u8; 1];
    stream.read_exact(&mut ready)?;
    assert_eq!(ready, [1]);
    Ok(())
}

fn write_worker_result(text: &str) -> Test {
    let Ok(path) = std::env::var("CRABINARY_POLICY_TEST_RESULT") else {
        return Ok(());
    };
    if path.is_empty() {
        return Ok(());
    }
    fs::write(PathBuf::from(path), text)?;
    Ok(())
}

fn spawn_barrier_children(
    project: &Project,
    test_name: &str,
    count: usize,
    env_for: impl Fn(usize) -> Vec<(&'static str, String)>,
) -> Outcome<Vec<(Child, PathBuf)>> {
    let pid = std::process::id();
    let socket = project.0.join(format!("barrier-{pid}.sock"));
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    listener.set_nonblocking(true)?;
    let exe = std::env::current_exe()?;
    let mut children = Vec::with_capacity(count);
    for index in 0..count {
        let result = project.0.join(format!(
            "policy-worker-{}-{}.result",
            std::process::id(),
            index
        ));
        let _ = fs::remove_file(&result);
        let mut command = Command::new(&exe);
        sanitize_compiler_env(&mut command);
        command
            .arg("--exact")
            .arg(child_test_name(test_name))
            .arg("--nocapture")
            .envs(env_for(index))
            .env("CRABINARY_POLICY_TEST_SOCKET", &socket)
            .env("CRABINARY_POLICY_TEST_RESULT", &result)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        children.push((command.spawn()?, result));
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut streams = Vec::with_capacity(count);
    while streams.len() < count {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                streams.push(stream);
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::Interrupted =>
            {
                if Instant::now() >= deadline {
                    for (mut child, _) in children {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    return Err(
                        std::io::Error::other("timed out waiting for barrier children").into(),
                    );
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
    drop(listener);
    let _ = fs::remove_file(&socket);
    for stream in &mut streams {
        let mut ready = [0u8; 1];
        stream.read_exact(&mut ready)?;
        assert_eq!(ready, [1]);
    }
    for stream in &mut streams {
        stream.write_all(&[1])?;
    }
    Ok(children)
}

fn wait_child_bounded(child: &mut Child, timeout: Duration) -> Outcome<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("timed out waiting for barrier child").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn finish_barrier_children(children: Vec<(Child, PathBuf)>) -> Outcome<Vec<String>> {
    let mut results = Vec::with_capacity(children.len());
    for (mut child, result) in children {
        let status = wait_child_bounded(&mut child, Duration::from_secs(30))?;
        assert!(
            status.success(),
            "barrier child failed with {}: {}",
            status,
            result.display()
        );
        results.push(fs::read_to_string(&result)?);
    }
    Ok(results)
}

fn observation(
    key: SnapshotHash,
    scope: SnapshotHash,
    event: DemandEvent,
    build_token: u64,
) -> DemandObservation {
    DemandObservation {
        key,
        scope,
        query_kind: QUERY_KIND,
        build_token,
        event,
        stored: matches!(event, DemandEvent::FirstDemand { stored: true }),
        encoded_projection_bytes: 16,
        recompute_cpu_ns: None,
        validate_read_cpu_ns: None,
        maintenance_cpu_ns: 0,
        additional_physical_bytes: None,
    }
}

struct ProbeResolver;

impl DepReadResolver for ProbeResolver {
    fn resolve(&mut self, entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>> {
        if entry.kind == DepReadKind::EnvVar && entry.key == "PROBE" {
            Some(Some(SnapshotHash::hash_bytes(b"1")))
        } else {
            None
        }
    }
}

fn test_read_log() -> Outcome<SealedReadLog> {
    let mut buf = Vec::new();
    SealedReadLog::append_entry(
        &mut buf,
        &DepReadEntry {
            kind: DepReadKind::EnvVar,
            key: "PROBE",
            value_hash: Some(SnapshotHash::hash_bytes(b"1")),
        },
    )?;
    Ok(SealedReadLog::seal(buf)?)
}

fn publish_generation_with_optional(
    store: &GenerationStore,
    k1: SnapshotHash,
    predecessors: &[&GenerationLease],
    blob: &[u8],
    optional_logical: Option<&str>,
) -> Outcome<(SnapshotHash, SnapshotHash)> {
    let logical = format!("$TARGET/deps/{k1}");
    let required_outputs = [(ArtifactKind::Rlib, logical.as_str())];
    let request = GenerationRequest {
        k1,
        unit_id: UnitId(k1),
        config_id: ConfigId(k1),
        tool_version: "test-tool",
        codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        required_outputs: &required_outputs,
        predecessors,
    };
    let log = test_read_log()?;
    let mut staged = store.begin_stage(request)?;
    let digest = staged.stage_blob_bytes(blob)?;
    let byte_len = u64::try_from(blob.len())?;
    let mut artifacts = vec![StoredArtifactEntry {
        kind: ArtifactKind::Rlib,
        logical_path: logical.clone(),
        blob_digest: digest,
        byte_len,
        mandatory: true,
        optional_omitted: false,
    }];
    if let Some(logical_path) = optional_logical {
        artifacts.push(StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: logical_path.to_owned(),
            blob_digest: SnapshotHash::ZERO,
            byte_len: 0,
            mandatory: false,
            optional_omitted: true,
        });
    }
    let manifest = GenerationManifest {
        format_version: MANIFEST_FORMAT_VERSION,
        tool_version: "test-tool".to_owned(),
        k1,
        unit_id: UnitId(k1),
        config_id: ConfigId(k1),
        codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        read_log: log,
        i09: I09Summary::default(),
        i10: I10Summary::default(),
        predecessor_generations: predecessors.iter().map(|lease| lease.gen_key()).collect(),
        artifacts,
        completion_ok: true,
    };
    let gen_key = manifest.generation_key();
    staged.commit(&manifest, || Ok(true))?;
    Ok((gen_key, digest))
}

pub(super) fn publish_generation(
    store: &GenerationStore,
    k1: SnapshotHash,
    predecessors: &[&GenerationLease],
    blob: &[u8],
) -> Outcome<(SnapshotHash, SnapshotHash)> {
    publish_generation_with_optional(store, k1, predecessors, blob, None)
}

fn publish_generation_with_omission(
    store: &GenerationStore,
    k1: SnapshotHash,
    predecessors: &[&GenerationLease],
    blob: &[u8],
    optional_logical: &str,
) -> Outcome<(SnapshotHash, SnapshotHash)> {
    publish_generation_with_optional(store, k1, predecessors, blob, Some(optional_logical))
}

pub(super) fn lookup_generation(
    store: &GenerationStore,
    k1: SnapshotHash,
    predecessors: &[&GenerationLease],
) -> Outcome<GenerationLease> {
    let logical = format!("$TARGET/deps/{k1}");
    let required_outputs = [(ArtifactKind::Rlib, logical.as_str())];
    let request = GenerationRequest {
        k1,
        unit_id: UnitId(k1),
        config_id: ConfigId(k1),
        tool_version: "test-tool",
        codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        required_outputs: &required_outputs,
        predecessors,
    };
    let mut resolver = ProbeResolver;
    let looked = store.lookup_k1(request, &mut resolver)?;
    let lease = looked
        .outcome
        .into_stored()
        .ok_or_else(|| std::io::Error::other("generation was not stored"))?;
    Ok(lease)
}

fn write_orphan(store: &GenerationStore, index: usize) -> Outcome<PathBuf> {
    let digest = SnapshotHash::hash_bytes(format!("orphan-{index}").as_bytes());
    let path = store.blob_path(digest);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, [b'x'; 8])?;
    Ok(path)
}

#[test]
fn policy_174_reserve_worker() -> Test {
    let Ok(store_dir) = std::env::var("CRABINARY_POLICY_TEST_STORE") else {
        return Ok(());
    };
    let key = SnapshotHash::from_hex(&std::env::var("CRABINARY_POLICY_TEST_KEY")?)?;
    wait_for_parent_barrier()?;
    let store = GenerationStore::open(PathBuf::from(store_dir))?;
    let prior = super::super::policy::reserve_demand(&store, key)?;
    write_worker_result(&prior.to_string())?;
    Ok(())
}

#[test]
fn policy_173_sample_worker() -> Test {
    let Ok(store_dir) = std::env::var("CRABINARY_POLICY_TEST_STORE") else {
        return Ok(());
    };
    let index: usize = std::env::var("CRABINARY_POLICY_TEST_INDEX")?.parse()?;
    wait_for_parent_barrier()?;
    let store = GenerationStore::open(PathBuf::from(store_dir))?;
    let scope = SnapshotHash::hash_bytes(b"worker scope");
    let key = SnapshotHash::hash_bytes(format!("worker-key-{index}").as_bytes());
    let token = u64::try_from(index)?;
    let mut first = observation(
        key,
        scope,
        DemandEvent::FirstDemand { stored: false },
        token,
    );
    first.encoded_projection_bytes = 32;
    first.recompute_cpu_ns = Some(8_000);
    first.additional_physical_bytes = Some(1024);
    super::super::policy::observe_demand(&store, &first)?;
    let mut consume = observation(
        key,
        scope,
        DemandEvent::ValidConsumption,
        token.saturating_add(100),
    );
    consume.encoded_projection_bytes = 32;
    consume.validate_read_cpu_ns = Some(500);
    super::super::policy::observe_demand(&store, &consume)?;
    let mut invalidate = observation(key, scope, DemandEvent::Invalidation, 0);
    invalidate.encoded_projection_bytes = 32;
    super::super::policy::observe_demand(&store, &invalidate)?;
    write_worker_result("done")?;
    Ok(())
}

#[test]
fn failed_generator_forwards_stdout_verbatim_without_processing_directives() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn probe() {}")?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() -> std::io::Result<()> {
            use std::io::Write;
            std::io::stderr().write_all(b"stderr:\xff\0\n")?;
            std::io::stdout().write_all(b"cargo::warning=ignored\ncargo::error=missing SDK\n\xfe\n")?;
            std::process::exit(1)
        }"#,
    )?;
    let output = run_public_cli(
        &p,
        &p.0.join("target/store"),
        "build",
        &["--locked", "--target-dir=target", "--message-format=json"],
    )?;
    assert_eq!(exit_code(&output)?, 101);
    assert_eq!(
        output.stderr,
        b"stderr:\xff\0\ncargo::warning=ignored\ncargo::error=missing SDK\n\xfe\n"
    );
    let stdout = std::str::from_utf8(&output.stdout)?;
    assert!(!stdout.contains("missing SDK"));
    let last = parse_json(stdout.lines().next_back().ok_or("missing build result")?)?;
    assert_eq!(last.get("success").and_then(Json::as_bool), Some(false));
    Ok(())
}

#[test]
fn successful_generator_preserves_raw_stderr_and_distinguishes_directive_errors() -> Test {
    let p = Project::new()?;
    fs::write(p.0.join("src/lib.rs"), "pub fn probe() {}")?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() -> std::io::Result<()> {
            use std::io::Write;
            std::io::stderr().write_all(b"raw:\xff\0\n")?;
            println!("cargo::rerun-if-changed=mode");
            if std::fs::read_to_string("mode")? == "error" {
                println!("cargo::error=missing SDK");
            }
            Ok(())
        }"#,
    )?;
    let build = |mode: &str| -> Outcome<std::process::Output> {
        fs::write(p.0.join("mode"), mode)?;
        run_public_cli(
            &p,
            &p.0.join("target/store"),
            "build",
            &["--locked", "--target-dir=target", "--message-format=json"],
        )
    };
    let success = build("ok")?;
    assert_eq!(exit_code(&success)?, 0);
    assert_eq!(success.stderr, b"raw:\xff\0\n");
    let failure = build("error")?;
    assert_eq!(exit_code(&failure)?, 101);
    let diagnostic = failure
        .stderr
        .strip_prefix(b"raw:\xff\0\ncrabinary: ")
        .ok_or("missing raw stderr or tool diagnostic prefix")?;
    assert!(std::str::from_utf8(diagnostic)?.contains("missing SDK"));
    Ok(())
}

#[test]
fn storage_controls_are_absent_from_compiled_generators_and_explicit_unit_environment() -> Test {
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    for policy in ["33", "174"] {
        let p = Project::new()?;
        fs::write(
            p.0.join("build.rs"),
            r#"fn main() {
                assert!(option_env!("CRABINARY_STORAGE_POLICY").is_none());
                assert!(option_env!("CRABINARY_POLICY_LOG").is_none());
                assert!(std::env::var_os("CRABINARY_STORAGE_POLICY").is_none());
                assert!(std::env::var_os("CRABINARY_POLICY_LOG").is_none());
                println!("cargo::rustc-env=CRABINARY_STORAGE_POLICY=33");
                println!("cargo::rustc-env=CRABINARY_POLICY_LOG=injected");
                println!("cargo::rustc-env=GENERATOR_VALUE=42");
            }"#,
        )?;
        fs::write(
            p.0.join("src/main.rs"),
            r#"fn main() {
                const { assert!(option_env!("CRABINARY_STORAGE_POLICY").is_none()) };
                const { assert!(option_env!("CRABINARY_POLICY_LOG").is_none()) };
                println!("{}", env!("GENERATOR_VALUE"));
            }"#,
        )?;
        let output = fixture_command(&cli, &p.0)
            .args([
                "build",
                "--locked",
                "--target-dir=target",
                "--message-format=json",
            ])
            .env("CRABINARY_STORE_DIR", p.0.join("target/store"))
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", &adapter)
            .env("CRABINARY_STORAGE_POLICY", policy)
            .env("CRABINARY_POLICY_LOG", p.0.join("policy.log"))
            .output()?;
        assert_eq!(
            exit_code(&output)?,
            0,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let program = Command::new(p.0.join("target/debug/probe")).output()?;
        assert_eq!(exit_code(&program)?, 0);
        assert_eq!(program.stdout, b"42\n");
    }
    Ok(())
}

#[test]
fn generator_cache_write_failure_warns_without_losing_generated_output() -> Test {
    let p = Project::new()?;
    let target = p.0.join("target");
    let store = target.join("store");
    fs::create_dir_all(&target)?;
    let gate = fs::File::create(target.join("gate"))?;
    gate.try_lock()?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() -> std::io::Result<()> {
            use std::{env, fs, path::PathBuf};
            let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
            fs::write(out.join("value.rs"), "42")?;
            println!("cargo::rerun-if-changed=build.rs");
            fs::write("target/ready", "")?;
            fs::File::open("target/gate")?.lock_shared()
        }"#,
    )?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() { println!("{}", include!(concat!(env!("OUT_DIR"), "/value.rs"))); }"#,
    )?;
    let cli = cli_binary()?;
    let child = fixture_command(&cli, &p.0)
        .args([
            "build",
            "--locked",
            "--target-dir=target",
            "--message-format=json",
        ])
        .env("CRABINARY_STORE_DIR", &store)
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
        .stdout(fs::File::create(target.join("stdout"))?)
        .stderr(fs::File::create(target.join("stderr"))?)
        .spawn()?;
    let mut child = std::mem::DropGuard::new(child, |mut child| {
        let _ = child.kill();
        let _ = child.wait();
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut wait_for_event = || -> Test {
        if child.try_wait()?.is_some() || Instant::now() >= deadline {
            let stderr = fs::read_to_string(target.join("stderr"))?;
            return Err(format!("generator did not stage: {stderr}").into());
        }
        std::thread::park_timeout(Duration::from_millis(5));
        Ok(())
    };
    let ready = target.join("ready");
    while !ready.try_exists()? {
        wait_for_event()?;
    }
    let transaction = fs::File::open(store.join("transaction.lock"))?;
    transaction.try_lock_shared()?;
    drop(gate);
    let staging = store.join("staging");
    let stage = loop {
        if let Some(entry) = fs::read_dir(&staging)?.next() {
            break entry?.path();
        }
        wait_for_event()?;
    };
    fs::create_dir(stage.join("manifest.tmp"))?;
    drop(transaction);
    let status = wait_child_bounded(&mut child, Duration::from_secs(30))?;
    let stderr = fs::read_to_string(target.join("stderr"))?;
    assert!(status.success(), "{stderr}");
    assert!(
        stderr.lines().any(|line| {
            line.starts_with("crabinary: ")
                && line.contains("cache write failed")
                && line.contains("manifest.tmp")
        }),
        "{stderr}"
    );
    assert!(!fs::read_to_string(target.join("stdout"))?.contains("cache write failed"));
    let program = Command::new(target.join("debug/probe")).output()?;
    assert_eq!(exit_code(&program)?, 0);
    assert_eq!(program.stdout, b"42\n");
    Ok(())
}

#[test]
fn generator_never_reuses_output_for_an_input_changed_after_read() -> Test {
    let p = Project::new()?;
    let store = p.0.join("target/store");
    fs::write(p.0.join("value"), "21")?;
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main() { std::process::exit(include!(concat!(env!("OUT_DIR"), "/value.rs"))); }"#,
    )?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main() -> std::io::Result<()> {
            use std::{env, fs, path::PathBuf};
            let value = fs::read_to_string("value")?;
            if value == "21" {
                fs::write("value", "42")?;
            }
            let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
            fs::write(out.join("value.rs"), value)?;
            println!("cargo::rerun-if-changed=value");
            Ok(())
        }"#,
    )?;
    let args = ["--locked", "--target-dir=target"];
    let first = run_public_cli(&p, &store, "build", &args)?;
    assert_eq!(fs::read_to_string(p.0.join("value"))?, "42");
    assert_eq!(exit_code(&first)?, 101);
    let next = run_public_cli(&p, &store, "run", &args)?;
    assert_eq!(
        exit_code(&next)?,
        42,
        "{}",
        String::from_utf8_lossy(&next.stderr)
    );
    let cached = run_public_cli(&p, &store, "run", &args)?;
    assert_eq!(exit_code(&cached)?, 42);
    Ok(())
}

#[test]
fn generator_reports_own_cpu_elapsed_and_unique_blocks_on_success_and_failure() -> Test {
    use std::os::unix::fs::MetadataExt as _;

    let p = Project::new()?;
    let store = p.0.join("target/store");
    fs::write(p.0.join("src/lib.rs"), "pub fn probe() {}")?;
    fs::write(
        p.0.join("build.rs"),
        r#"use std::{env, fs, path::PathBuf};
        fn ticks() -> u64 {
            let stat = fs::read_to_string("/proc/self/stat").unwrap();
            stat.rsplit_once(')').unwrap().1.split_whitespace().skip(11).take(2)
                .map(|n| n.parse::<u64>().unwrap()).sum()
        }
        fn main() -> std::io::Result<()> {
            assert!(env::var_os("CRABINARY_OBSERVE_FILE").is_none());
            let end = ticks() + 4;
            while ticks() < end { std::hint::spin_loop(); }
            let mode = fs::read_to_string("mode")?;
            let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(&mode);
            fs::create_dir_all(&dir)?;
            let data = dir.join("data");
            fs::write(&data, vec![7; 2 * 1024 * 1024])?;
            fs::hard_link(&data, dir.join("alias"))?;
            fs::write("written", data.as_os_str().as_encoded_bytes())?;
            println!("cargo::rerun-if-changed=mode");
            if mode == "fail" { std::process::exit(9); }
            Ok(())
        }"#,
    )?;
    let cli = cli_binary()?;
    for (mode, code) in [("ok", 0), ("fail", 101)] {
        fs::write(p.0.join("mode"), mode)?;
        let explain = p.0.join(format!("{mode}.jsonl"));
        let started = Instant::now();
        let result = fixture_command(&cli, &p.0)
            .args([
                "build",
                "--locked",
                "--target-dir=target",
                "--message-format=json",
                "--explain-file",
            ])
            .arg(&explain)
            .env("CRABINARY_STORE_DIR", &store)
            .env("CRABINARY_BIN", &cli)
            .env("CRABINARY_ADAPTER_BIN", adapter_binary()?)
            .env("CRABINARY_OBSERVE_FILE", p.0.join("private"))
            .output()?;
        let elapsed = started.elapsed();
        assert_eq!(
            exit_code(&result)?,
            code,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let file = fs::read_to_string(p.0.join("written"))?;
        assert!(Path::new(&file).ends_with(Path::new(mode).join("data")));
        let bytes = fs::metadata(file)?.blocks() * 512;
        let records = fs::read_to_string(explain)?;
        let script = records
            .lines()
            .map(parse_json)
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .find(|v| v.get("stage").and_then(|s| s.as_str()) == Some("build-script"))
            .ok_or("missing script metrics")?;
        let metric = |key: &str| -> Outcome<u64> {
            Ok(u64::try_from(
                script
                    .get(key)
                    .and_then(Json::as_i64)
                    .ok_or("missing metric")?,
            )?)
        };
        let cpu = metric("cpu_time_ns")?;
        let wall = metric("elapsed_time_ns")?;
        assert!(cpu >= 3_000_000_000 / rustix::param::clock_ticks_per_second());
        assert!(wall > 0 && u128::from(wall) <= elapsed.as_nanos());
        assert!((bytes..bytes * 2).contains(&metric("additional_bytes")?));
    }
    Ok(())
}

#[test]
fn generator_behavior_through_public_cli_preserves_generated_output_and_rerun_rules() -> Test {
    let p = Project::new()?;
    let store = p.0.join("store");
    fs::write(
        p.0.join("src/main.rs"),
        r#"fn main(){ std::process::exit(include!(concat!(env!("OUT_DIR"),"/value.rs"))); }"#,
    )?;
    fs::write(
        p.0.join("build.rs"),
        r#"fn main(){
        use std::{env,fs,io::Write,path::PathBuf};
        if env::var_os("CRABINARY_STORAGE_POLICY").is_some() { panic!("policy leaked to build script"); }
        let file=PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("value.rs");
        fs::write("location",file.to_str().unwrap()).unwrap();
        fs::copy("value",file).unwrap();
        fs::OpenOptions::new().create(true).append(true).open("runs").unwrap().write_all(b"x").unwrap();
        println!("cargo::rerun-if-changed=value");
    }"#,
    )?;
    let run = |value: i32, noise: &str| -> Outcome<std::process::Output> {
        fs::write(p.0.join("value"), value.to_string())?;
        fs::write(p.0.join("noise"), noise)?;
        run_public_cli(&p, &store, "run", &["--locked", "--target-dir=target"])
    };
    let first = run(21, "x")?;
    assert_eq!(
        exit_code(&first)?,
        21,
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(fs::read_to_string(p.0.join("runs"))?, "x");
    let location = fs::read_to_string(p.0.join("location"))?;
    assert_eq!(fs::read_to_string(&location)?, "21");
    let second = run(21, "xx")?;
    assert_eq!(
        exit_code(&second)?,
        21,
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(fs::read_to_string(p.0.join("runs"))?, "x");
    assert_eq!(fs::read_to_string(&location)?, "21");
    let third = run(27, "xx")?;
    assert_eq!(
        exit_code(&third)?,
        27,
        "{}",
        String::from_utf8_lossy(&third.stderr)
    );
    assert_eq!(fs::read_to_string(p.0.join("runs"))?, "xx");
    assert_eq!(fs::read_to_string(&location)?, "27");
    fs::remove_file(&location)?;
    let fourth = run(27, "xxx")?;
    assert_eq!(
        exit_code(&fourth)?,
        27,
        "{}",
        String::from_utf8_lossy(&fourth.stderr)
    );
    assert_eq!(fs::read_to_string(p.0.join("runs"))?, "xxx");
    assert_eq!(fs::read_to_string(&location)?, "27");
    Ok(())
}
#[test]
fn relink_behavior_through_public_cli_preserves_outputs_and_relinks_private_edits() -> Test {
    let p = Project::new()?;
    let store = p.0.join("store");
    let lib = p.0.join("src/lib.rs");
    let original =
        "pub struct Item(pub std::sync::Arc<i32>); #[inline(never)] pub fn value()->i32 { 13 }";
    fs::write(&lib, original)?;
    fs::write(
        p.0.join("src/main.rs"),
        "fn send<T:Send>(){} fn main(){send::<probe::Item>(); std::process::exit(probe::value());}",
    )?;
    let exe = p.0.join("target/debug/probe");
    let first = run_public_cli(&p, &store, "run", &["--locked", "--target-dir=target"])?;
    assert_eq!(exit_code(&first)?, 13);
    assert!(exe.is_file());
    let first_modified = fs::metadata(&exe)?.modified()?;
    let first_bytes = fs::read(&exe)?;
    let second = run_public_cli(&p, &store, "run", &["--locked", "--target-dir=target"])?;
    assert_eq!(exit_code(&second)?, 13);
    assert_eq!(fs::metadata(&exe)?.modified()?, first_modified);
    assert_eq!(fs::read(&exe)?, first_bytes);
    fs::write(&lib, original.replace("13", "17"))?;
    let changed = run_public_cli(&p, &store, "run", &["--locked", "--target-dir=target"])?;
    assert_eq!(exit_code(&changed)?, 17);
    assert_ne!(fs::metadata(&exe)?.modified()?, first_modified);
    assert_ne!(fs::read(&exe)?, first_bytes);
    let direct = Command::new(&exe).status()?;
    assert_eq!(direct.code(), Some(17));
    Ok(())
}
#[test]
fn private_edit_relinks_only_affected_output_and_records_object_reuse() -> Test {
    let p = Project::new()?;
    fs::create_dir_all(p.0.join("src/bin"))?;
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[workspace]\n\n[[bin]]\nname='affected'\npath='src/bin/affected.rs'\n\n[[bin]]\nname='unaffected'\npath='src/bin/unaffected.rs'\n",
    )?;
    let lib = p.0.join("src/lib.rs");
    let original = "#[inline(never)] pub fn value()->i32 { 13 }";
    fs::write(&lib, original)?;
    fs::write(
        p.0.join("src/bin/affected.rs"),
        "fn main(){ std::process::exit(probe::value()); }",
    )?;
    fs::write(
        p.0.join("src/bin/unaffected.rs"),
        "fn main(){ std::process::exit(9); }",
    )?;
    let store = p.0.join("store");
    let affected_args = ["--bin", "affected", "--locked", "--target-dir=target"];
    let unaffected_args = ["--bin", "unaffected", "--locked", "--target-dir=target"];
    let (code, _) = run_public_cli_explained(&p, &store, "run", &affected_args)?;
    assert_eq!(code, 13);
    let (code, _) = run_public_cli_explained(&p, &store, "run", &unaffected_args)?;
    assert_eq!(code, 9);
    let affected_exe = p.0.join("target/debug/affected");
    let unaffected_exe = p.0.join("target/debug/unaffected");
    let unaffected_mtime = fs::metadata(&unaffected_exe)?.modified()?;
    let unaffected_bytes = fs::read(&unaffected_exe)?;
    let affected_bytes = fs::read(&affected_exe)?;
    fs::write(&lib, original.replace("13", "17"))?;
    let (code, explanations) = run_public_cli_explained(&p, &store, "run", &affected_args)?;
    assert_eq!(code, 17);
    let target_name = |record: &CliExplanation| {
        record
            .change_path
            .last()
            .is_some_and(|name| name == "affected")
    };
    let affected_link = explanations
        .iter()
        .find(|record| record.stage == "link" && target_name(record))
        .ok_or_else(|| std::io::Error::other("missing affected link record"))?;
    assert_eq!(
        affected_link.decision,
        ReuseDecision::RecomputedInputChanged
    );
    let affected_object = explanations
        .iter()
        .find(|record| record.stage == "object" && target_name(record))
        .ok_or_else(|| std::io::Error::other("missing affected object record"))?;
    assert!(matches!(
        affected_object.decision,
        ReuseDecision::CacheHit | ReuseDecision::EarlyCutoffValidated
    ));
    assert_ne!(fs::read(&affected_exe)?, affected_bytes);
    let (code, explanations) = run_public_cli_explained(&p, &store, "run", &unaffected_args)?;
    assert_eq!(code, 9);
    let (execution, explanations) = explanations
        .split_last()
        .ok_or_else(|| std::io::Error::other("missing unaffected execution"))?;
    assert_eq!(execution.stage, "run-failed");
    assert_eq!(execution.decision, ReuseDecision::RecomputedForced);
    assert_eq!(
        execution.change_path.last().map(String::as_str),
        Some("exit_code=9")
    );
    assert!(explanations.iter().all(|record| matches!(
        record.decision,
        ReuseDecision::CacheHit | ReuseDecision::EarlyCutoffValidated
    )));
    let unaffected_link = explanations
        .iter()
        .find(|record| record.stage == "link")
        .ok_or_else(|| std::io::Error::other("missing unaffected link record"))?;
    assert_eq!(unaffected_link.decision, ReuseDecision::CacheHit);
    assert_eq!(fs::metadata(&unaffected_exe)?.modified()?, unaffected_mtime);
    assert_eq!(fs::read(&unaffected_exe)?, unaffected_bytes);
    let direct = Command::new(&affected_exe).status()?;
    assert_eq!(direct.code(), Some(17));
    Ok(())
}
#[test]
fn policy_174_reservations_are_distinct_and_persisted_across_racing_processes() -> Test {
    let p = Project::new()?;
    let store_path = p.0.join("store");
    let store = GenerationStore::open(store_path.clone())?;
    let key = SnapshotHash::hash_bytes(b"racing demand key");
    let mut seed = PolicySampleLedger::new(8);
    for index in 0..256_u32 {
        seed.observe_request(SnapshotHash::hash_bytes(&index.to_le_bytes()));
    }
    store.save_policy_ledger(&seed)?;
    let workers = 4_usize;
    let children = spawn_barrier_children(&p, "policy_174_reserve_worker", workers, |_| {
        vec![
            (
                "CRABINARY_POLICY_TEST_STORE",
                store_path.to_string_lossy().into_owned(),
            ),
            ("CRABINARY_POLICY_TEST_KEY", key.to_string()),
        ]
    })?;
    let results = finish_barrier_children(children)?;
    let mut priors = results
        .iter()
        .map(|text| text.parse::<u32>())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    priors.sort_unstable();
    let expected: Vec<u32> = (0..u32::try_from(workers)?).collect();
    assert_eq!(priors, expected);
    let ledger = store.load_policy_ledger()?;
    assert_eq!(ledger.seen_count(key), u32::try_from(workers)?);
    Ok(())
}
#[test]
fn policy_173_measures_size_classes_and_scores_eight_completed_samples() -> Test {
    assert_eq!(size_class(0), 0);
    assert_eq!(size_class(1), 0);
    assert_eq!(size_class(2), 1);
    assert_eq!(size_class(3), 1);
    assert_eq!(size_class(7), 2);
    assert_eq!(size_class(8), 3);
    assert_eq!(size_class(1023), 9);
    assert_eq!(size_class(1024), 10);
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let scope = SnapshotHash::hash_bytes(b"scope-eight");
    let targets = [0_u32, 1, 2, 0, 1, 2, 0, 1];
    for (index, target) in targets.iter().enumerate() {
        let key = SnapshotHash::hash_bytes(format!("identity-{index}").as_bytes());
        let token = u64::try_from(index)? + 1;
        let event = DemandEvent::FirstDemand {
            stored: *target > 0,
        };
        let mut first = observation(key, scope, event, token);
        first.recompute_cpu_ns = Some(8_000);
        first.maintenance_cpu_ns = 100;
        first.additional_physical_bytes = Some(1024);
        assert!(super::super::policy::observe_demand(&store, &first)?.window_started);
        for use_index in 0..*target {
            let mut consume = observation(
                key,
                scope,
                DemandEvent::ValidConsumption,
                token.saturating_add(10 + u64::from(use_index)),
            );
            consume.validate_read_cpu_ns = Some(500);
            assert!(super::super::policy::observe_demand(&store, &consume)?.credited);
        }
        if *target > 0 {
            let duplicate = observation(key, scope, DemandEvent::ValidConsumption, token + 10);
            assert!(!super::super::policy::observe_demand(&store, &duplicate)?.credited);
        }
        let mut unused = observation(key, scope, DemandEvent::UnusedRequest, token + 50);
        unused.validate_read_cpu_ns = Some(500);
        assert!(!super::super::policy::observe_demand(&store, &unused)?.credited);
        let mut invalidate = observation(key, scope, DemandEvent::Invalidation, 0);
        invalidate.maintenance_cpu_ns = 20;
        let closed = super::super::policy::observe_demand(&store, &invalidate)?;
        assert!(closed.window_completed);
        assert!(closed.sample.is_some());
    }
    let ledger = store.load_policy_ledger()?;
    let bucket = ledger
        .bucket(QUERY_KIND, 4)
        .ok_or_else(|| std::io::Error::other("missing scored bucket"))?;
    assert_eq!(bucket.sample_count, 8);
    assert!((bucket.mean_expected_uses_h - 7.0 / 8.0).abs() < 1e-9);
    assert_eq!(bucket.sum_recompute_cpu_ns, 64_000);
    assert_eq!(bucket.sum_validate_read_cpu_ns, 8 * 500);
    assert_eq!(bucket.sum_maintenance_cpu_ns, 8 * 120);
    assert_eq!(bucket.sum_extra_physical_bytes_d, 8 * 1024);
    let request = p.request(CliCommand::Check, &[]);
    let policy = AdmittedPolicy::from_kind(
        &store,
        CachePolicyKind::CpuPerByte173,
        &request,
        admitted_config(&request)?,
    )?;
    let decision = policy.decide(QUERY_KIND, 4, 0);
    assert!(decision.should_store);
    assert_eq!(decision.effective_policy, CachePolicyKind::CpuPerByte173);
    assert_eq!(policy.kind(), CachePolicyKind::CpuPerByte173);
    assert_eq!(policy.requested_kind(), CachePolicyKind::CpuPerByte173);
    assert_eq!(policy.snapshot().kind(), CachePolicyKind::CpuPerByte173);
    let cost = PublicationCost {
        query_kind: QUERY_KIND,
        expected_uses_h: 1.0,
        recompute_cpu_ns: 4_000,
        validate_read_cpu_ns: 0,
        maintenance_cpu_ns: 0,
        encoded_projection_bytes: 16,
        new_block_bytes: 1024,
        index_reference_bytes: 0,
        block_already_stored: false,
    };
    assert!(policy.submit_optional_publication(SnapshotHash::hash_bytes(b"queued-policy"), &cost));
    assert_eq!(policy.drain_optional_publications().len(), 1);
    Ok(())
}
#[test]
fn policy_173_closes_h0_windows_at_window_end() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let scope = SnapshotHash::hash_bytes(b"scope-expiry");
    let key = SnapshotHash::hash_bytes(b"h0-identity");
    let mut first = observation(key, scope, DemandEvent::FirstDemand { stored: false }, 1);
    first.encoded_projection_bytes = 64;
    first.recompute_cpu_ns = Some(10_000);
    first.additional_physical_bytes = Some(2048);
    super::super::policy::observe_demand(&store, &first)?;
    for step in 1..DEMAND_WINDOW_REQUESTS {
        let mut unused = observation(key, scope, DemandEvent::UnusedRequest, u64::from(step) + 1);
        unused.validate_read_cpu_ns = Some(200);
        let outcome = super::super::policy::observe_demand(&store, &unused)?;
        assert!(!outcome.window_completed);
    }
    assert!(store.load_policy_ledger()?.bucket(QUERY_KIND, 6).is_none());
    let mut last = observation(key, scope, DemandEvent::UnusedRequest, 200);
    last.validate_read_cpu_ns = Some(400);
    let closed = super::super::policy::observe_demand(&store, &last)?;
    assert!(closed.window_completed);
    assert!(closed.sample.is_some());
    let bucket = store
        .load_policy_ledger()?
        .bucket(QUERY_KIND, 6)
        .ok_or_else(|| std::io::Error::other("missing h0 bucket"))?
        .clone();
    assert_eq!(bucket.sample_count, 1);
    assert!(bucket.mean_expected_uses_h.abs() < 1e-12);
    assert_eq!(bucket.sum_validate_read_cpu_ns, (99 * 200 + 400) / 100);
    Ok(())
}
#[test]
fn policy_173_uses_saved_calibration_and_keeps_sparse_fallback() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let scope = SnapshotHash::hash_bytes(b"scope-expiry");
    let calibrated_key = SnapshotHash::hash_bytes(b"calibrated-stored");
    let mut stored = observation(
        calibrated_key,
        scope,
        DemandEvent::FirstDemand { stored: true },
        300,
    );
    stored.encoded_projection_bytes = 32;
    stored.recompute_cpu_ns = Some(7_000);
    stored.validate_read_cpu_ns = Some(400);
    stored.maintenance_cpu_ns = 50;
    stored.additional_physical_bytes = Some(512);
    super::super::policy::observe_demand(&store, &stored)?;
    super::super::policy::observe_demand(
        &store,
        &observation(calibrated_key, scope, DemandEvent::Invalidation, 0),
    )?;
    let omitted_key = SnapshotHash::hash_bytes(b"calibrated-omitted");
    let mut omitted = observation(
        omitted_key,
        scope,
        DemandEvent::FirstDemand { stored: false },
        301,
    );
    omitted.encoded_projection_bytes = 32;
    omitted.recompute_cpu_ns = Some(7_000);
    omitted.maintenance_cpu_ns = 10;
    omitted.additional_physical_bytes = Some(512);
    super::super::policy::observe_demand(&store, &omitted)?;
    super::super::policy::observe_demand(
        &store,
        &observation(omitted_key, scope, DemandEvent::ValidConsumption, 302),
    )?;
    super::super::policy::observe_demand(
        &store,
        &observation(omitted_key, scope, DemandEvent::Invalidation, 0),
    )?;
    let calibrated = store
        .load_policy_ledger()?
        .bucket(QUERY_KIND, 5)
        .ok_or_else(|| std::io::Error::other("missing calibrated bucket"))?
        .clone();
    assert_eq!(calibrated.sample_count, 2);
    assert_eq!(calibrated.sum_validate_read_cpu_ns, 800);

    let sparse_key = SnapshotHash::hash_bytes(b"sparse-omitted");
    let mut sparse = observation(
        sparse_key,
        scope,
        DemandEvent::FirstDemand { stored: false },
        400,
    );
    sparse.encoded_projection_bytes = 256;
    sparse.recompute_cpu_ns = Some(5_000);
    sparse.additional_physical_bytes = Some(1024);
    super::super::policy::observe_demand(&store, &sparse)?;
    let sparse_closed = super::super::policy::observe_demand(
        &store,
        &observation(sparse_key, scope, DemandEvent::Invalidation, 0),
    )?;
    assert!(sparse_closed.sample.is_none());
    assert!(store.load_policy_ledger()?.bucket(QUERY_KIND, 8).is_none());
    Ok(())
}
#[test]
fn policy_173_windows_and_samples_persist_across_store_reopen() -> Test {
    let p = Project::new()?;
    let store_path = p.0.join("store");
    let scope = SnapshotHash::hash_bytes(b"scope-reopen");
    let key = SnapshotHash::hash_bytes(b"reopen-identity");
    let store = GenerationStore::open(store_path.clone())?;
    let mut first = observation(key, scope, DemandEvent::FirstDemand { stored: false }, 1);
    first.recompute_cpu_ns = Some(6_000);
    first.additional_physical_bytes = Some(1024);
    super::super::policy::observe_demand(&store, &first)?;
    drop(store);
    let reopened = GenerationStore::open(store_path)?;
    let mut consume = observation(key, scope, DemandEvent::ValidConsumption, 2);
    consume.validate_read_cpu_ns = Some(700);
    assert!(super::super::policy::observe_demand(&reopened, &consume)?.credited);
    let closed = super::super::policy::observe_demand(
        &reopened,
        &observation(key, scope, DemandEvent::Invalidation, 0),
    )?;
    assert!(closed.sample.is_some());
    let ledger = reopened.load_policy_ledger()?;
    let bucket = ledger
        .bucket(QUERY_KIND, 4)
        .ok_or_else(|| std::io::Error::other("missing reopened bucket"))?;
    assert_eq!(bucket.sample_count, 1);
    assert_eq!(bucket.sum_recompute_cpu_ns, 6_000);
    assert_eq!(bucket.sum_validate_read_cpu_ns, 700);
    Ok(())
}

#[test]
fn policy_173_samples_merge_across_processes_without_lost_updates() -> Test {
    let p = Project::new()?;
    let store_path = p.0.join("store");
    let store = GenerationStore::open(store_path.clone())?;
    let workers = 4_usize;
    let children = spawn_barrier_children(&p, "policy_173_sample_worker", workers, |index| {
        vec![
            (
                "CRABINARY_POLICY_TEST_STORE",
                store_path.to_string_lossy().into_owned(),
            ),
            ("CRABINARY_POLICY_TEST_INDEX", index.to_string()),
        ]
    })?;
    let results = finish_barrier_children(children)?;
    assert!(results.iter().all(|result| result == "done"));
    let ledger = store.load_policy_ledger()?;
    let bucket = ledger
        .bucket(QUERY_KIND, 5)
        .ok_or_else(|| std::io::Error::other("missing merged bucket"))?;
    assert_eq!(bucket.sample_count, u32::try_from(workers)?);
    assert!((bucket.mean_expected_uses_h - 1.0).abs() < 1e-9);
    assert_eq!(bucket.sum_recompute_cpu_ns, 8_000 * u64::try_from(workers)?);
    assert_eq!(
        bucket.sum_validate_read_cpu_ns,
        500 * u64::try_from(workers)?
    );
    Ok(())
}
#[test]
fn publication_queue_ranks_by_net_cpu_saved_per_extra_byte_under_contention() {
    let first_id = SnapshotHash::hash_bytes(b"rank-first");
    let second_id = SnapshotHash::hash_bytes(b"rank-second");
    let first_cost = PublicationCost {
        query_kind: QUERY_KIND,
        expected_uses_h: 1.0,
        recompute_cpu_ns: 6_000,
        validate_read_cpu_ns: 0,
        maintenance_cpu_ns: 0,
        encoded_projection_bytes: 16,
        new_block_bytes: 4 * 1024,
        index_reference_bytes: 0,
        block_already_stored: false,
    };
    let second_cost = PublicationCost {
        recompute_cpu_ns: 4_000,
        encoded_projection_bytes: 32,
        new_block_bytes: 1024,
        ..first_cost
    };
    let first = PublicationCandidate::from_cost(first_id, &first_cost);
    let second = PublicationCandidate::from_cost(second_id, &second_cost);
    assert!(second.priority() > first.priority());
    let queue = Arc::new(PublicationQueue::new());
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for candidate in [first, second] {
            let queue = Arc::clone(&queue);
            handles.push(scope.spawn(move || queue.submit_ranked(candidate)));
        }
        for handle in handles {
            assert!(handle.join().unwrap_or(false));
        }
    });
    let drained = queue.drain_ranked();
    assert_eq!(
        drained
            .iter()
            .map(|candidate| candidate.identity)
            .collect::<Vec<_>>(),
        vec![second_id, first_id]
    );
    let reversed = PublicationQueue::new();
    assert!(reversed.submit_ranked(PublicationCandidate::from_cost(second_id, &second_cost)));
    assert!(reversed.submit_ranked(PublicationCandidate::from_cost(first_id, &first_cost)));
    assert_eq!(
        reversed
            .drain_ranked()
            .iter()
            .map(|candidate| candidate.identity)
            .collect::<Vec<_>>(),
        vec![second_id, first_id]
    );
    let unprofitable_cost = PublicationCost {
        recompute_cpu_ns: 4_000,
        maintenance_cpu_ns: 4_000,
        ..second_cost
    };
    assert!(!reversed.submit_ranked(PublicationCandidate::from_cost(
        SnapshotHash::hash_bytes(b"unprofitable"),
        &unprofitable_cost
    )));
}

#[test]
fn publication_ranking_charges_only_new_blocks_for_a_preinstalled_shared_block() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let block = vec![b's'; 1024];
    let (_, digest) = publish_generation(
        &store,
        SnapshotHash::hash_bytes(b"shared-block-k1"),
        &[],
        &block,
    )?;
    assert_eq!(fs::read(store.blob_path(digest))?, block);
    let first_id = SnapshotHash::hash_bytes(b"shared-first");
    let second_id = SnapshotHash::hash_bytes(b"shared-second");
    let first_cost = PublicationCost {
        query_kind: QUERY_KIND,
        expected_uses_h: 1.0,
        recompute_cpu_ns: 6_000,
        validate_read_cpu_ns: 0,
        maintenance_cpu_ns: 0,
        encoded_projection_bytes: 16,
        new_block_bytes: 4 * 1024,
        index_reference_bytes: 1024,
        block_already_stored: false,
    };
    let second_cost = PublicationCost {
        recompute_cpu_ns: 4_000,
        encoded_projection_bytes: 32,
        new_block_bytes: 1024,
        index_reference_bytes: 0,
        block_already_stored: false,
        ..first_cost
    };
    let unshared = PublicationCandidate::from_cost(first_id, &first_cost);
    let second = PublicationCandidate::from_cost(second_id, &second_cost);
    assert!(second.priority() > unshared.priority());
    let shared_cost = PublicationCost {
        block_already_stored: true,
        ..first_cost
    };
    assert_eq!(shared_cost.additional_bytes(), 1024);
    let shared = PublicationCandidate::from_cost(first_id, &shared_cost);
    assert!(shared.priority() > second.priority());
    let queue = PublicationQueue::new();
    assert!(queue.submit_ranked(shared));
    assert!(queue.submit_ranked(second));
    let order = queue.drain_ranked();
    assert_eq!(order[0].identity, first_id);
    assert_eq!(order[0].sample.extra_physical_bytes_d, 1024);
    Ok(())
}
#[test]
fn ordinary_reclamation_retains_active_current_and_referenced_outputs() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let parent_k1 = SnapshotHash::hash_bytes(b"retain-parent");
    let child_k1 = SnapshotHash::hash_bytes(b"retain-child");
    let (parent_gen, parent_blob) = publish_generation(&store, parent_k1, &[], b"parent-blob")?;
    let parent_lease = lookup_generation(&store, parent_k1, &[])?;
    let (child_gen, child_blob) =
        publish_generation(&store, child_k1, &[&parent_lease], b"child-blob")?;
    let parent_manifest = store.manifest_path(parent_k1, parent_gen);
    let child_manifest = store.manifest_path(child_k1, child_gen);
    let manifest_bytes = fs::read(&child_manifest)?;
    let manifest_digest = SnapshotHash::hash_bytes(&manifest_bytes);
    let stale = child_manifest.with_extension(format!("{manifest_digest}.lease"));
    fs::write(&stale, b"")?;
    let orphan = write_orphan(&store, 0)?;
    let report = reclaim_ordinary(&store)?;
    assert!(report.retained_generations >= 2);
    assert!(parent_manifest.exists());
    assert!(child_manifest.exists());
    assert!(store.blob_path(parent_blob).exists());
    assert!(store.blob_path(child_blob).exists());
    assert!(!stale.exists());
    assert_eq!(report.removed_transients, 1);
    assert!(!orphan.exists());
    assert!(report.removed_blobs >= 1);
    assert!(report.inspected <= 32);
    assert!(report.removed <= 32);
    drop(parent_lease);
    let second = reclaim_ordinary(&store)?;
    assert!(parent_manifest.exists());
    assert!(store.blob_path(parent_blob).exists());
    assert!(store.blob_path(child_blob).exists());
    assert!(second.retained_generations >= 2);
    Ok(())
}

#[test]
fn ordinary_reclamation_is_bounded_and_resumes_on_later_requests() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let k1 = SnapshotHash::hash_bytes(b"bounded-live");
    let (gen_key, live_blob) = publish_generation(&store, k1, &[], b"live-blob")?;
    let manifest = store.manifest_path(k1, gen_key);
    let mut orphans = Vec::new();
    for index in 0..40_usize {
        orphans.push(write_orphan(&store, index)?);
    }
    let mut total_removed = 0_usize;
    let mut calls = 0_usize;
    loop {
        let report = reclaim_ordinary(&store)?;
        calls += 1;
        assert!(report.inspected <= 32);
        assert!(report.removed <= 32);
        total_removed = total_removed.saturating_add(report.removed_blobs);
        let remaining = orphans.iter().filter(|path| path.exists()).count();
        if calls == 1 {
            assert!(remaining > 0);
            assert!(report.removed_blobs > 0);
        }
        if remaining == 0 {
            break;
        }
        assert!(calls < 20, "bounded reclamation did not converge");
    }
    assert_eq!(total_removed, 40);
    assert!(calls >= 2);
    assert!(manifest.exists());
    assert!(store.blob_path(live_blob).exists());
    Ok(())
}
#[test]
fn package_reads_exclude_both_output_roots_but_not_source_edits() -> Test {
    let p = Project::new()?;
    let build = p.0.join("intermediate");
    let target = p.0.join("artifacts");
    let validation = &mut super::super::stored::Validation {
        root: &p.0,
        target: &build,
        final_target: &target,
        env: &BTreeMap::new(),
        interfaces: &BTreeMap::new(),
    };
    let read = DepReadEntry {
        kind: DepReadKind::DirectoryEntry,
        key: p.0.to_str().ok_or("non-UTF-8 fixture")?,
        value_hash: None,
    };
    let baseline = validation
        .resolve(&read)
        .flatten()
        .ok_or("no package hash")?;
    for dir in [&build, &target] {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("output"), b"generated")?;
        assert_eq!(validation.resolve(&read), Some(Some(baseline)));
    }
    fs::write(p.0.join("src/lib.rs"), "pub const A: u8 = 1;")?;
    let changed = validation
        .resolve(&read)
        .flatten()
        .ok_or("no updated hash")?;
    assert_ne!(changed, baseline);
    Ok(())
}
#[test]
fn materialize_skips_optional_omitted_entries_and_preserves_mandatory_outputs() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let target = p.0.join("target");
    let k1 = SnapshotHash::hash_bytes(b"materialize-omission");
    let optional_logical = "$TARGET/deps/optional_symbol_names.bin";
    let (_, blob) =
        publish_generation_with_omission(&store, k1, &[], b"mandatory-output", optional_logical)?;
    let lease = lookup_generation(&store, k1, &[])?;
    let env: super::super::stored::Environment = BTreeMap::new();
    let interfaces: BTreeMap<PathBuf, SnapshotHash> = BTreeMap::new();
    let validation = super::super::stored::Validation {
        root: &p.0,
        target: &target,
        final_target: &target,
        env: &env,
        interfaces: &interfaces,
    };
    validation.materialize(&lease)?;
    let mandatory_path = remap_from_logical(&format!("$TARGET/deps/{k1}"), &p.0, &target);
    assert_eq!(fs::read(mandatory_path)?, b"mandatory-output".to_vec());
    let optional_path = remap_from_logical(optional_logical, &p.0, &target);
    assert!(!optional_path.exists());
    assert!(store.blob_path(blob).exists());
    assert!(
        lease
            .manifest()
            .artifacts
            .iter()
            .any(|entry| entry.optional_omitted)
    );
    Ok(())
}
#[test]
fn corrupt_policy_files_recover_to_sparse_fallback_and_rewrite_clean_state() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    fs::write(store.policy_samples_path(), b"corrupt ledger")?;
    fs::write(
        store.root().join("policy_observations.bin"),
        b"corrupt windows",
    )?;
    let request = p.request(CliCommand::Check, &[]);
    let policy = AdmittedPolicy::from_kind(
        &store,
        CachePolicyKind::CpuPerByte173,
        &request,
        admitted_config(&request)?,
    )?;
    let decision = policy.decide(QUERY_KIND, 4, 0);
    assert_eq!(decision.effective_policy, CachePolicyKind::Fixed33);
    assert!(!decision.should_store);
    let scope = SnapshotHash::hash_bytes(b"recover-scope");
    let key = SnapshotHash::hash_bytes(b"recover-identity");
    let mut first = observation(key, scope, DemandEvent::FirstDemand { stored: false }, 1);
    first.recompute_cpu_ns = Some(5_000);
    first.validate_read_cpu_ns = Some(100);
    first.additional_physical_bytes = Some(1024);
    super::super::policy::observe_demand(&store, &first)?;
    super::super::policy::observe_demand(
        &store,
        &observation(key, scope, DemandEvent::Invalidation, 0),
    )?;
    let ledger = store.load_policy_ledger()?;
    assert_eq!(
        ledger
            .bucket(QUERY_KIND, 4)
            .ok_or_else(|| std::io::Error::other("missing recovered bucket"))?
            .sample_count,
        1
    );
    Ok(())
}

fn observation_file_with_version(version: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut writer = crate::wire::WireWriter::new(&mut out);
        writer.write_raw(&crate::wire::WIRE_MAGIC);
        writer.write_raw(&super::super::policy::OBSERVATION_MAGIC);
        writer.write_u16(crate::wire::WIRE_VERSION);
        writer.write_u32(version);
        writer.write_raw(body);
    }
    let digest = SnapshotHash::hash_bytes(&out);
    crate::wire::WireWriter::new(&mut out).write_raw(digest.as_bytes());
    out
}

fn legacy_v1_observation_body(scope: SnapshotHash, key: SnapshotHash) -> Outcome<Vec<u8>> {
    let mut body = Vec::new();
    let mut writer = crate::wire::WireWriter::new(&mut body);
    writer.write_count(1)?;
    key.encode(&mut writer);
    scope.encode(&mut writer);
    writer.write_str(QUERY_KIND)?;
    writer.write_u8(4);
    writer.write_bool(false);
    writer.write_u32(1);
    writer.write_u32(0);
    writer.write_u64(16);
    writer.write_u64(0);
    writer.write_u32(0);
    writer.write_u64(0);
    writer.write_u32(0);
    writer.write_u64(0);
    writer.write_bool(false);
    writer.write_u8(0);
    writer.write_count(0)?;
    Ok(body)
}

#[test]
fn policy_observations_old_version_file_is_discarded_and_next_request_recovers_default_state()
-> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let observations = store.root().join("policy_observations.bin");
    let scope = SnapshotHash::hash_bytes(b"legacy-scope");
    let stale_key = SnapshotHash::hash_bytes(b"legacy-identity");
    let legacy = observation_file_with_version(1, &legacy_v1_observation_body(scope, stale_key)?);
    fs::write(&observations, &legacy)?;
    let key = SnapshotHash::hash_bytes(b"next-identity");
    let first = super::super::policy::observe_demand(
        &store,
        &observation(key, scope, DemandEvent::FirstDemand { stored: false }, 1),
    )?;
    assert!(first.window_started);
    assert!(!first.window_completed);
    let second = super::super::policy::observe_demand(
        &store,
        &observation(key, scope, DemandEvent::ValidConsumption, 2),
    )?;
    assert!(!second.window_started);
    assert!(second.credited);
    let rewritten = fs::read(&observations)?;
    assert_ne!(rewritten, legacy);
    let stale = super::super::policy::observe_demand(
        &store,
        &observation(
            stale_key,
            scope,
            DemandEvent::FirstDemand { stored: false },
            3,
        ),
    )?;
    assert!(stale.window_started);
    Ok(())
}

#[test]
fn policy_observations_current_version_truncated_file_reports_error_not_reset() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let observations = store.root().join("policy_observations.bin");
    let mut body = Vec::new();
    crate::wire::WireWriter::new(&mut body).write_count(1)?;
    fs::write(
        &observations,
        observation_file_with_version(super::super::policy::OBSERVATION_VERSION, &body),
    )?;
    let scope = SnapshotHash::hash_bytes(b"truncated-scope");
    let key = SnapshotHash::hash_bytes(b"truncated-identity");
    let result = super::super::policy::observe_demand(
        &store,
        &observation(key, scope, DemandEvent::FirstDemand { stored: false }, 1),
    );
    assert!(matches!(
        result,
        Err(crate::error::CrabinaryError::WireTruncated { .. })
    ));
    Ok(())
}

#[test]
fn policy_173_demand_windows_are_scoped_by_observation_scope() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let key = SnapshotHash::hash_bytes(b"shared-identity");
    let scope_a = SnapshotHash::hash_bytes(b"scope-a");
    let scope_b = SnapshotHash::hash_bytes(b"scope-b");
    let mut first_a = observation(key, scope_a, DemandEvent::FirstDemand { stored: true }, 1);
    first_a.recompute_cpu_ns = Some(4_000);
    first_a.validate_read_cpu_ns = Some(400);
    first_a.additional_physical_bytes = Some(1024);
    assert!(super::super::policy::observe_demand(&store, &first_a)?.window_started);
    let mut first_b = observation(key, scope_b, DemandEvent::FirstDemand { stored: false }, 2);
    first_b.recompute_cpu_ns = Some(8_000);
    first_b.additional_physical_bytes = Some(2048);
    assert!(super::super::policy::observe_demand(&store, &first_b)?.window_started);
    let mut consume_b = observation(key, scope_b, DemandEvent::ValidConsumption, 10);
    consume_b.validate_read_cpu_ns = Some(600);
    assert!(super::super::policy::observe_demand(&store, &consume_b)?.credited);
    let closed_b = super::super::policy::observe_demand(
        &store,
        &observation(key, scope_b, DemandEvent::Invalidation, 0),
    )?;
    assert!(closed_b.window_completed);
    let sample_b = closed_b
        .sample
        .ok_or_else(|| std::io::Error::other("missing scope b sample"))?;
    assert_eq!(sample_b.recompute_cpu_ns, 8_000);
    assert_eq!(sample_b.expected_uses_h, 1.0);
    let use_a = super::super::policy::observe_demand(
        &store,
        &observation(key, scope_a, DemandEvent::ValidConsumption, 11),
    )?;
    assert!(!use_a.window_started);
    assert!(use_a.credited);
    let closed_a = super::super::policy::observe_demand(
        &store,
        &observation(key, scope_a, DemandEvent::Invalidation, 0),
    )?;
    assert!(closed_a.window_completed);
    let sample_a = closed_a
        .sample
        .ok_or_else(|| std::io::Error::other("missing scope a sample"))?;
    assert_eq!(sample_a.recompute_cpu_ns, 4_000);
    assert_eq!(sample_a.expected_uses_h, 1.0);
    Ok(())
}

#[test]
fn ordinary_reclamation_preserves_conflict_isolated_artifacts() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let k1 = SnapshotHash::hash_bytes(b"isolated-conflict");
    let (_gen_a, blob_a) = publish_generation(&store, k1, &[], b"conflict-a")?;
    let logical = format!("$TARGET/deps/{k1}");
    let required_outputs = [(ArtifactKind::Rlib, logical.as_str())];
    let request = GenerationRequest {
        k1,
        unit_id: UnitId(k1),
        config_id: ConfigId(k1),
        tool_version: "test-tool",
        codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        required_outputs: &required_outputs,
        predecessors: &[],
    };
    let mut staged = store.begin_stage(request)?;
    let incoming = b"conflict-b";
    let blob_b = staged.stage_blob_bytes(incoming)?;
    let manifest = GenerationManifest {
        format_version: MANIFEST_FORMAT_VERSION,
        tool_version: "test-tool".to_owned(),
        k1,
        unit_id: UnitId(k1),
        config_id: ConfigId(k1),
        codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        read_log: test_read_log()?,
        i09: I09Summary::default(),
        i10: I10Summary::default(),
        predecessor_generations: Vec::new(),
        artifacts: vec![StoredArtifactEntry {
            kind: ArtifactKind::Rlib,
            logical_path: logical.clone(),
            blob_digest: blob_b,
            byte_len: u64::try_from(incoming.len())?,
            mandatory: true,
            optional_omitted: false,
        }],
        completion_ok: true,
    };
    let conflict = staged.commit(&manifest, || Ok(true));
    assert!(matches!(
        conflict,
        Err(crate::error::CrabinaryError::CacheConflict { .. })
    ));
    let isolated = store.root().join("isolated").join(k1.to_string());
    assert!(fs::read_dir(&isolated)?.next().is_some());
    let orphan = write_orphan(&store, 0)?;
    let report = reclaim_ordinary(&store)?;
    assert!(!orphan.exists());
    assert!(report.removed_blobs >= 1);
    assert!(store.blob_path(blob_a).exists());
    assert!(store.blob_path(blob_b).exists());
    assert!(fs::read_dir(&isolated)?.next().is_some());
    Ok(())
}

#[test]
fn ordinary_reclamation_preserves_rejected_isolated_artifacts() -> Test {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let k1 = SnapshotHash::hash_bytes(b"isolated-rejected");
    let (_gen, blob) = publish_generation(&store, k1, &[], b"rejected-blob")?;
    let blob_path = store.blob_path(blob);
    fs::set_permissions(&blob_path, fs::Permissions::from_mode(0o644))?;
    fs::write(&blob_path, b"tampered-blob")?;
    assert!(lookup_generation(&store, k1, &[]).is_err());
    let isolated = store.root().join("isolated").join(k1.to_string());
    assert!(fs::read_dir(&isolated)?.next().is_some());
    let orphan = write_orphan(&store, 1)?;
    let report = reclaim_ordinary(&store)?;
    assert!(!orphan.exists());
    assert!(report.removed_blobs >= 1);
    assert!(blob_path.exists());
    assert!(fs::read_dir(&isolated)?.next().is_some());
    Ok(())
}

#[test]
fn ordinary_reclamation_liveness_probes_are_independent_of_candidate_budget() -> Test {
    let p = Project::new()?;
    let store = GenerationStore::open(p.0.join("store"))?;
    let mut live = Vec::new();
    for index in 0..40_usize {
        let k1 = SnapshotHash::hash_bytes(format!("many-{index}").as_bytes());
        let (_gen_key, blob) =
            publish_generation(&store, k1, &[], format!("live-{index}").as_bytes())?;
        live.push(blob);
    }
    let orphan = write_orphan(&store, 99)?;
    let mut removed = 0_usize;
    let mut calls = 0_usize;
    while orphan.exists() {
        let report = reclaim_ordinary(&store)?;
        calls += 1;
        assert!(report.inspected <= 32);
        assert!(report.removed <= 32);
        removed = removed.saturating_add(report.removed_blobs);
        assert!(
            calls < 20,
            "reclamation never removed orphan with many live manifests"
        );
    }
    assert!(removed >= 1);
    for blob in live {
        assert!(store.blob_path(blob).exists());
    }
    Ok(())
}

#[test]
fn publish_returns_lease_when_source_changes_after_recheck() -> Test {
    use super::super::stored::{AFTER_COMMIT, TOOL, Validation, digest};

    let p = Project::new()?;
    let root = p.0.clone();
    let target = root.join("target");
    fs::create_dir_all(target.join("deps"))?;
    let store = GenerationStore::open(root.join("store"))?;
    let src = root.join("src/lib.rs");
    fs::write(&src, "fn original() {}")?;
    let source_digest = digest(&src)?;
    let mut log_bytes = Vec::new();
    SealedReadLog::append_entry(
        &mut log_bytes,
        &DepReadEntry {
            kind: DepReadKind::SourceFile,
            key: "$WORKSPACE/src/lib.rs",
            value_hash: Some(source_digest),
        },
    )?;
    let log = SealedReadLog::seal(log_bytes)?;
    let artifact = target.join("deps/out.rlib");
    fs::write(&artifact, b"rlib bytes")?;
    let k1 = SnapshotHash::hash_bytes(b"publish-after-recheck");
    let required = [(ArtifactKind::Rlib, "$TARGET/deps/out.rlib")];
    let request = GenerationRequest {
        k1,
        unit_id: UnitId(k1),
        config_id: ConfigId(k1),
        tool_version: TOOL,
        codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        required_outputs: &required,
        predecessors: &[],
    };
    let env = BTreeMap::new();
    let interfaces = BTreeMap::new();
    let mut validation = Validation {
        root: &root,
        target: &target,
        final_target: &target,
        env: &env,
        interfaces: &interfaces,
    };
    let edited = src.clone();
    AFTER_COMMIT.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            let _ = fs::write(&edited, "fn edited() {}");
        }));
    });
    let files = [(ArtifactKind::Rlib, artifact)];
    let published = validation.publish(
        &store,
        request,
        log,
        &(I09Summary::default(), I10Summary::default()),
        &files,
        &mut Vec::new(),
    )?;
    assert_eq!(
        fs::read_to_string(&src)?,
        "fn edited() {}",
        "source edit did not run after recheck"
    );
    let lease = published.ok_or("publication was not stored")?;
    assert_eq!(lease.manifest().artifacts.len(), 1);
    Ok(())
}

fn write_external_pic_object(source: &Path, object: &Path, value: i32) -> Test {
    fs::write(
        source,
        format!("int probe_external(void) {{ return {value}; }}\n"),
    )?;
    let compiled = Command::new("/usr/bin/cc")
        .args([
            "-c",
            "-fPIC",
            "-O0",
            "-fno-asynchronous-unwind-tables",
            "-o",
        ])
        .arg(object)
        .arg(source)
        .status()?;
    assert!(compiled.success());
    Ok(())
}

fn dlopen_consumer(scratch: &Path) -> Outcome<PathBuf> {
    let source = scratch.join("consumer.c");
    let consumer = scratch.join("consumer");
    fs::write(
        &source,
        "#include <dlfcn.h>\n\
         #include <stdio.h>\n\
         typedef int (*probe_value_fn)(void);\n\
         int main(int argc, char **argv) {\n\
         \x20   if (argc != 2) { fprintf(stderr, \"usage: %s libprobe.so\\n\", argv[0]); return 2; }\n\
         \x20   void *handle = dlopen(argv[1], RTLD_NOW);\n\
         \x20   if (handle == NULL) { fprintf(stderr, \"dlopen: %s\\n\", dlerror()); return 3; }\n\
         \x20   probe_value_fn probe_value = (probe_value_fn)(void *)dlsym(handle, \"probe_value\");\n\
         \x20   if (probe_value == NULL) { fprintf(stderr, \"dlsym: %s\\n\", dlerror()); return 4; }\n\
         \x20   printf(\"%d\\n\", probe_value());\n\
         \x20   return 0;\n\
         }\n",
    )?;
    let compiled = Command::new("/usr/bin/cc")
        .arg("-o")
        .arg(&consumer)
        .arg(&source)
        .arg("-ldl")
        .status()?;
    assert!(compiled.success());
    Ok(consumer)
}

fn consumed_cdylib_value(consumer: &Path, shared: &Path) -> Outcome<i32> {
    let output = Command::new(consumer).arg(shared).output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "consumer failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(std::str::from_utf8(&output.stdout)?.trim().parse()?)
}

#[test]
fn cdylib_honors_external_pic_object_replaced_at_same_path() -> Test {
    let p = Project::new()?;
    let scratch = Scratch::new()?;
    fs::create_dir_all(&scratch.0)?;
    let store = scratch.0.join("store");
    let object = scratch.0.join("custom.o");
    let external_source = scratch.0.join("value.c");
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[lib]\ncrate-type=['rlib','cdylib']\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        "unsafe extern \"C\" { safe fn probe_external() -> i32; }\n\
         #[unsafe(no_mangle)] pub extern \"C\" fn probe_value() -> i32 { probe_external() }\n",
    )?;
    fs::create_dir_all(p.0.join(".cargo"))?;
    fs::write(
        p.0.join(".cargo/config.toml"),
        format!("[build]\nrustflags=['-Clink-arg={}']\n", object.display()),
    )?;
    write_external_pic_object(&external_source, &object, 13)?;
    let consumer = dlopen_consumer(&scratch.0)?;
    let dir = p.0.join("target/debug");
    let archive = dir.join("libprobe.rlib");
    let shared = dir.join("libprobe.so");
    let args = ["--locked", "--lib", "--target-dir=target"];
    let first = run_public_cli(&p, &store, "build", &args)?;
    assert_eq!(
        exit_code(&first)?,
        0,
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(fs::read(&archive)?.starts_with(b"!<arch>\n"));
    let dynamic = fs::read(&shared)?;
    assert!(dynamic.starts_with(b"\x7fELF"));
    assert!(dynamic.windows(11).any(|name| name == b"probe_value"));
    assert_eq!(consumed_cdylib_value(&consumer, &shared)?, 13);
    let (code, explanations) = run_public_cli_explained(&p, &store, "build", &args)?;
    assert_eq!(code, 0);
    let object_record = explanations
        .iter()
        .find(|record| record.stage == "object")
        .ok_or_else(|| std::io::Error::other("missing object explanation"))?;
    assert!(
        matches!(
            object_record.decision,
            ReuseDecision::CacheHit | ReuseDecision::EarlyCutoffValidated
        ),
        "decision: {:?}",
        object_record.decision
    );
    assert_eq!(consumed_cdylib_value(&consumer, &shared)?, 13);
    write_external_pic_object(&external_source, &object, 17)?;
    let changed = run_public_cli(&p, &store, "build", &args)?;
    assert_eq!(
        exit_code(&changed)?,
        0,
        "{}",
        String::from_utf8_lossy(&changed.stderr)
    );
    assert_eq!(consumed_cdylib_value(&consumer, &shared)?, 17);
    fs::remove_file(&object)?;
    let missing = run_public_cli(&p, &store, "build", &args)?;
    assert_eq!(
        exit_code(&missing)?,
        101,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&missing.stdout),
        String::from_utf8_lossy(&missing.stderr)
    );
    Ok(())
}

fn cdylib_compiler_artifact_seen(stdout: &str) -> bool {
    stdout
        .lines()
        .filter_map(|line| parse_json(line).ok())
        .any(|value| {
            value.get("reason").and_then(Json::as_str) == Some("compiler-artifact")
                && value
                    .get("target")
                    .and_then(|target| target.get("crate_types"))
                    .and_then(Json::as_array)
                    .is_some_and(|crate_types| {
                        crate_types
                            .iter()
                            .any(|kind| kind.as_str() == Some("cdylib"))
                    })
        })
}

#[test]
fn check_cdylib_fifo_link_arg_is_not_opened() -> Test {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;

    let p = Project::new()?;
    let scratch = Scratch::new()?;
    fs::create_dir_all(&scratch.0)?;
    let fifo = scratch.0.join("fifo.o");
    let stdout_path = scratch.0.join("check-stdout");
    let stderr_path = scratch.0.join("check-stderr");
    let made = Command::new("/usr/bin/mkfifo").arg(&fifo).status()?;
    assert!(made.success());
    fs::write(
        p.0.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[lib]\ncrate-type=['cdylib']\n[workspace]\n",
    )?;
    fs::write(
        p.0.join("src/lib.rs"),
        "pub fn probe_value() -> i32 { 13 }\n",
    )?;
    fs::write(
        p.0.join("build.rs"),
        format!(
            "fn main() {{ println!(\"cargo::rustc-link-arg-cdylib={}\"); }}\n",
            fifo.display()
        ),
    )?;
    let cli = cli_binary()?;
    let adapter = adapter_binary()?;
    let mut command = fixture_command(&cli, &p.0);
    let mut child = command
        .arg("check")
        .args([
            "--locked",
            "--lib",
            "--target-dir=target",
            "--message-format=json",
        ])
        .env("CRABINARY_STORE_DIR", scratch.0.join("store"))
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORAGE_POLICY", "173")
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout_path)?)
        .stderr(fs::File::create(&stderr_path)?)
        .process_group(0)
        .spawn()?;
    let kill_group = |child: &Child| {
        if let Ok(raw) = i32::try_from(child.id())
            && let Some(pid) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut fifo_opened = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                kill_group(&child);
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
        if fs::OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
            .open(&fifo)
            .is_ok()
        {
            fifo_opened = true;
        }
        if Instant::now() >= deadline {
            kill_group(&child);
            let _ = child.kill();
            let _ = child.wait();
            let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
            return Err(
                format!("check timed out: fifo_opened={fifo_opened} stderr:{stderr}").into(),
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = fs::read_to_string(&stdout_path)?;
    let stderr = fs::read_to_string(&stderr_path)?;
    assert!(
        !fifo_opened,
        "check opened fifo link arg; stdout:{stdout} stderr:{stderr}"
    );
    assert!(status.success(), "stdout:{stdout} stderr:{stderr}");
    assert!(
        cdylib_compiler_artifact_seen(&stdout),
        "missing cdylib compiler-artifact; stdout:{stdout} stderr:{stderr}"
    );
    Ok(())
}
