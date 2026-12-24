use super::{
    Revoked, effective_grants, ensure_dir, failure, lookup_at, lookup_in, parse_ledger, revoke_in,
};
use crate::capability::{Capability, Owner};
use crate::digest::Digest;
use crate::grant::{Binding, ExpectedBindings, Grant};
use crate::keys::Pin;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_authority(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("crabinary-revoke-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("authority")
}

fn pin() -> Pin {
    Pin::new(Digest::of(b"pin"))
}

fn binding(epoch: u64) -> Binding {
    Binding::new(
        pin(),
        "x86_64-unknown-linux-gnu".to_owned(),
        Digest::of(b"corpus"),
        Digest::of(b"population"),
        "0.1.0".to_owned(),
        epoch,
    )
}

fn grants_for(names: &[&str], binding: &Binding) -> Vec<Grant> {
    let rows: BTreeMap<Capability, Binding> = names
        .iter()
        .map(|name| (name.parse().unwrap(), binding.clone()))
        .collect();
    let table = crate::grant::GrantTable::new(rows.clone())
        .to_vec()
        .unwrap();
    Grant::parse(&table, &pin(), &ExpectedBindings::new(rows)).unwrap()
}

fn identities(grants: &[Grant]) -> BTreeSet<(Capability, Vec<u8>)> {
    grants
        .iter()
        .map(|grant| {
            (
                grant.capability().clone(),
                crate::canonical::to_vec(grant.binding()).unwrap(),
            )
        })
        .collect()
}

fn line(capability: &str, binding: &Binding) -> Vec<u8> {
    let cap: Capability = capability.parse().unwrap();
    super::row_line(&cap, binding).unwrap()
}

fn check_absent_ledger() {
    let authority = temp_authority("absent");
    let binding = binding(1);
    let grants = grants_for(&["generate.core"], &binding);
    let found = lookup_at(&authority, &grants);
    assert_eq!(found.effective.len(), 1);
    assert_eq!(found.revocations_digest, Digest::of(b""));
    assert!(!authority.join("revocations").exists());
    assert_eq!(authority.metadata().unwrap().mode() & 0o777, 0o700);
    let lock_mode = authority.join("lock").metadata().unwrap().mode() & 0o777;
    assert_eq!(lock_mode, 0o600);
}

fn check_malformed_ledger() {
    let binding = binding(1);
    let grants = grants_for(&["generate.core"], &binding);
    let hex = Digest::of(b"pin").to_hex();
    let bad_cases: Vec<Vec<u8>> = vec![
        line("generate.core", &binding)
            .into_iter()
            .take_while(|byte| *byte != b'\n')
            .collect(),
        format!(
            "{{\"binding\":{{\"corpus\":\"{hex}\",\"epoch\":1,\"pin\":\"{hex}\",\"population\":\"{hex}\",\"stage_version\":\"0.1.0\",\"target\":\"x86_64-unknown-linux-gnu\"}},\"capability\":\"generate.core\",\"extra\":1}}\n"
        )
        .into_bytes(),
        b"{\"capability\":\"generate.core\"}\n".to_vec(),
    ];
    for (index, bytes) in bad_cases.iter().enumerate() {
        let authority = temp_authority(&format!("bad{index}"));
        std::fs::create_dir_all(&authority).unwrap();
        std::fs::write(authority.join("revocations"), bytes).unwrap();
        let found = lookup_at(&authority, &grants);
        assert!(found.effective.is_empty(), "case {index}");
        assert_eq!(found.revocations_digest, Digest::of(b"unreadable"));
    }
}

fn check_unresolved_authority_closes_the_ledger() {
    let binding = binding(1);
    let grants = grants_for(&["generate.core"], &binding);
    let found = lookup_in(None, &grants);
    assert_eq!(found.effective.len(), 0);
    assert_eq!(found.revocations_digest, Digest::of(b"unresolved"));
    let cap: Capability = "generate.core".parse().unwrap();
    let error = revoke_in(None, &cap, &binding).unwrap_err();
    assert_eq!((error.operation, error.path), ("create", PathBuf::new()));
}

fn check_revoke_removes_exactly_one() {
    let authority = temp_authority("exact");
    let binding = binding(1);
    let grants = grants_for(&["generate.core", "lint.style"], &binding);
    let cap: Capability = "lint.style".parse().unwrap();
    revoke_in(Some(&authority), &cap, &binding).unwrap();
    let bytes = std::fs::read(authority.join("revocations")).unwrap();
    assert_eq!(bytes.last(), Some(&b'\n'));
    assert_eq!(bytes, line("lint.style", &binding));
    let found = lookup_at(&authority, &grants);
    assert_eq!(found.revocations_digest, Digest::of(&bytes));
    assert_eq!(identities(&found.effective).len(), 1);
    assert_eq!(
        found.effective[0].capability(),
        &"generate.core".parse().unwrap()
    );
    let again = lookup_at(&authority, &grants);
    assert_eq!(again.effective.len(), 1);
}

fn check_epoch_mismatch_stays() {
    let authority = temp_authority("epoch");
    let grants = grants_for(&["generate.core"], &binding(2));
    let cap: Capability = "generate.core".parse().unwrap();
    revoke_in(Some(&authority), &cap, &binding(1)).unwrap();
    let found = lookup_at(&authority, &grants);
    assert_eq!(found.effective.len(), 1);
}

fn check_target_mismatch_stays() {
    let authority = temp_authority("target");
    let aarch64 = Binding::new(
        pin(),
        "aarch64-unknown-linux-gnu".to_owned(),
        Digest::of(b"corpus"),
        Digest::of(b"population"),
        "0.1.0".to_owned(),
        1,
    );
    let grants = grants_for(&["generate.core"], &aarch64);
    let cap: Capability = "generate.core".parse().unwrap();
    revoke_in(Some(&authority), &cap, &binding(1)).unwrap();
    let found = lookup_at(&authority, &grants);
    assert_eq!(found.effective.len(), 1);
}

fn check_parse_ledger() {
    let binding = binding(1);
    let mut bytes = line("generate.core", &binding);
    bytes.extend(line("lint.style", &binding));
    let revoked = parse_ledger(&bytes).unwrap();
    assert_eq!(revoked.len(), 2);
    assert!(parse_ledger(&bytes[..bytes.len() - 1]).is_err());
    assert!(parse_ledger(b"").unwrap().is_empty());
    assert!(parse_ledger(b"\n").is_err());
    check_owned_by_mismatch();
}

fn check_owned_by_mismatch() {
    assert!(super::owned_by(1000, 1000));
    assert!(!super::owned_by(0, 1000));
    assert!(!super::owned_by(1001, 1000));
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn check_subset_property() {
    let mut state = 0x1234_5678u64;
    for case in 0..64u64 {
        let mut rows = BTreeMap::new();
        let count = 1 + usize::try_from(splitmix(&mut state) % 6).unwrap();
        for index in 0..count {
            let owner = Owner::ALL[usize::try_from(splitmix(&mut state) % 11).unwrap()];
            let name = format!("cap{case}_{index}");
            let cap = Capability::new(owner, &name).unwrap();
            let bind = Binding::new(
                pin(),
                "x86_64-unknown-linux-gnu".to_owned(),
                Digest::of(b"corpus"),
                Digest::of(b"population"),
                "0.1.0".to_owned(),
                1 + splitmix(&mut state) % 3,
            );
            rows.insert(cap, bind);
        }
        let table = crate::grant::GrantTable::new(rows.clone())
            .to_vec()
            .unwrap();
        let grants = Grant::parse(&table, &pin(), &ExpectedBindings::new(rows)).unwrap();
        let table_set = identities(&grants);
        let revoked: Revoked = table_set
            .iter()
            .filter(|_| splitmix(&mut state).is_multiple_of(2))
            .cloned()
            .collect();
        let effective = effective_grants(&grants, &revoked);
        let effective_set: BTreeSet<_> = effective
            .iter()
            .map(|grant| {
                (
                    grant.capability().clone(),
                    crate::canonical::to_vec(grant.binding()).unwrap(),
                )
            })
            .collect();
        assert!(effective_set.is_subset(&table_set), "case {case}");
        let expected: BTreeSet<_> = table_set.difference(&revoked).cloned().collect();
        assert_eq!(effective_set, expected, "case {case}");
    }
}

fn check_create_failure() {
    let base = temp_authority("createfail");
    let parent = base.parent().unwrap().join("plain-file");
    std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
    std::fs::write(&parent, b"x").unwrap();
    let authority = parent.join("authority");
    let cap: Capability = "generate.core".parse().unwrap();
    let error = revoke_in(Some(&authority), &cap, &binding(1)).unwrap_err();
    assert_eq!(error.operation, "create");
    assert_eq!(error.path, authority);
    assert_eq!(failure(&authority, "append").operation, "append");
}

fn check_append_failure_releases_lock() {
    let authority = temp_authority("appendfail");
    let binding = binding(1);
    let cap: Capability = "generate.core".parse().unwrap();
    revoke_in(Some(&authority), &cap, &binding).unwrap();
    let ledger = authority.join("revocations");
    let mut permissions = std::fs::metadata(&ledger).unwrap().permissions();
    permissions.set_mode(0o444);
    std::fs::set_permissions(&ledger, permissions).unwrap();
    let error = revoke_in(Some(&authority), &cap, &binding).unwrap_err();
    assert_eq!(error.operation, "append");
    assert_eq!(error.path, ledger);
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();
    let kept = parse_ledger(&std::fs::read(&ledger).unwrap()).unwrap();
    assert_eq!(kept.len(), 1);
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(authority.join("lock"))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(error) if std::time::Instant::now() >= deadline => {
                panic!("lock was not released within 5s after append failure: {error:?}")
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    lock.unlock().unwrap();
}

fn child_revoke() -> Option<()> {
    let authority = PathBuf::from(std::env::var("CRABINARY_REVOKE_TEST_AUTHORITY").ok()?);
    let cap: Capability = std::env::var("CRABINARY_REVOKE_TEST_CAP")
        .ok()?
        .parse()
        .ok()?;
    revoke_in(Some(&authority), &cap, &binding(1)).ok()?;
    Some(())
}

fn check_two_processes() {
    if child_revoke().is_some() {
        return;
    }
    let authority = temp_authority("twoproc");
    let exe = std::env::current_exe().unwrap();
    let mut children: Vec<(&str, std::process::Child)> = Vec::new();
    for name in ["lint.proc_a", "lint.proc_b"] {
        let child = std::process::Command::new(&exe)
            .args([
                "--exact",
                "revoke::tests::revoke_two_processes_holds_both_entries",
                "--nocapture",
            ])
            .env("CRABINARY_REVOKE_TEST_AUTHORITY", &authority)
            .env("CRABINARY_REVOKE_TEST_CAP", name)
            .env("CRABINARY_REVOKE_TEST_CHILD", "1")
            .spawn()
            .unwrap();
        children.push((name, child));
    }
    for (name, mut child) in children {
        let status = child.wait().unwrap();
        assert!(status.success(), "child {name}");
    }
    let revoked = parse_ledger(&std::fs::read(authority.join("revocations")).unwrap()).unwrap();
    assert_eq!(revoked.len(), 2);
    assert!(authority.join("revocations").exists());
}

#[test]
fn absent_ledger_gives_empty_digest() {
    check_absent_ledger();
}

#[test]
fn malformed_ledger_is_unreadable() {
    check_malformed_ledger();
}

#[test]
fn unresolved_authority_closes_the_ledger() {
    check_unresolved_authority_closes_the_ledger();
}

#[test]
fn revoke_removes_exactly_one_grant() {
    check_revoke_removes_exactly_one();
}

#[test]
fn revocation_of_epoch_one_keeps_epoch_two() {
    check_epoch_mismatch_stays();
}

#[test]
fn revocation_of_the_bootstrap_target_keeps_aarch64() {
    check_target_mismatch_stays();
}

#[test]
fn ledger_lines_parse_strictly() {
    check_parse_ledger();
}

#[test]
fn effective_set_is_subset_for_generated_pairs() {
    check_subset_property();
}

#[test]
fn create_failure_names_path_and_operation() {
    check_create_failure();
}

#[test]
fn append_failure_keeps_entry_and_releases_lock() {
    check_append_failure_releases_lock();
}

#[test]
fn revoke_two_processes_holds_both_entries() {
    check_two_processes();
}

fn create_concurrently(authority: &Path) -> Vec<bool> {
    let barrier = std::sync::Barrier::new(8);
    let create = || {
        barrier.wait();
        ensure_dir(authority).is_ok()
    };
    std::thread::scope(|scope| {
        let creators: Vec<_> = (0..8).map(|_| scope.spawn(create)).collect();
        let joined = creators.into_iter();
        joined.map(|creator| creator.join().unwrap()).collect()
    })
}

fn check_concurrent_creators() {
    for round in 0..32 {
        let authority = temp_authority(&format!("race-{round}")).join("nested/deeper");
        assert_eq!(create_concurrently(&authority), [true; 8]);
        assert_eq!(authority.metadata().unwrap().mode() & 0o777, 0o700);
    }
}

#[test]
fn concurrent_creators_of_the_authority_all_succeed() {
    check_concurrent_creators();
}
