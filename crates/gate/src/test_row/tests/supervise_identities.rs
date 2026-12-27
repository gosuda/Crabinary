use std::path::Path;

use super::super::supervise;

fn table_starts(rows: &[(i32, i32, i32, u64)]) -> std::collections::BTreeMap<i32, supervise::Proc> {
    rows.iter()
        .map(|&(pid, ppid, pgrp, start)| {
            let proc = supervise::Proc { ppid, pgrp, start };
            (pid, proc)
        })
        .collect()
}

#[test]
fn uid_parser_reads_first_field_as_bytes() {
    check_uid_parser();
}

fn check_uid_parser() {
    let status = b"Name:\tfake\xff\nUid:\t1000\t0\t0\t0\nGid:\t1000\t1000\t1000\t1000\n";
    assert_eq!(supervise::parse_uid(status), Some(1000));
    assert_eq!(supervise::parse_uid(b"Uid: 1234 999\n"), Some(1234));
    assert_eq!(supervise::parse_uid(b"Uid:\tgarbage\n"), None);
    assert_eq!(supervise::parse_uid(b"Name:\tfake\nGid:\t1000\n"), None);
    assert_eq!(supervise::parse_uid(b""), None);
}

#[test]
fn missing_own_uid_is_infrastructure() {
    check_missing_own_uid();
}

fn check_missing_own_uid() {
    let mut recorded = supervise::Recorded::new(100);
    let failure = supervise::find_survivors_in(
        Path::new("/tmp"),
        &mut recorded,
        std::collections::BTreeMap::new(),
        None,
    )
    .unwrap_err();
    assert_eq!(failure.code, 2);
    assert_eq!(failure.message, "infrastructure");
}

#[test]
fn leader_pid_reuse_never_overwrites_or_captures() {
    check_leader_reuse();
}

fn check_leader_reuse() {
    let mut recorded = supervise::Recorded::new(100);
    let first = table_starts(&[(100, 1, 100, 10), (200, 100, 100, 20)]);
    supervise::record_roots(Some(100), &first, &mut recorded);
    let reused = table_starts(&[
        (100, 1, 100, 999),
        (150, 100, 150, 150),
        (160, 1, 100, 160),
        (200, 1, 100, 20),
    ]);
    supervise::record_post_exit(&reused, &mut recorded);
    assert_eq!(recorded.pids[&100], 10);
    assert_eq!(recorded.pids[&200], 20);
    assert!(!recorded.pids.contains_key(&150));
    assert!(!recorded.pids.contains_key(&160));
}

#[test]
fn reused_worker_pids_require_current_ownership() {
    check_reused_workers();
}

fn check_reused_workers() {
    let mut recorded = supervise::Recorded::new(100);
    let first = table_starts(&[
        (100, 1, 100, 10),
        (150, 100, 100, 15),
        (250, 100, 100, 20),
        (350, 100, 100, 25),
    ]);
    supervise::record_roots(Some(100), &first, &mut recorded);
    let replacements = table_starts(&[
        (100, 1, 100, 10),
        (150, 1, 100, 30),
        (160, 150, 160, 35),
        (250, 100, 250, 40),
        (260, 1, 250, 45),
        (350, 1, 350, 50),
        (360, 350, 360, 55),
    ]);
    supervise::record_roots(Some(100), &replacements, &mut recorded);
    let detached = table_starts(&[
        (150, 1, 150, 30),
        (160, 1, 160, 35),
        (250, 1, 250, 40),
        (260, 1, 260, 45),
        (350, 1, 350, 50),
        (360, 1, 360, 55),
    ]);
    let survivors = supervise::find_survivors_in(
        Path::new("/unused"),
        &mut recorded,
        detached,
        Some(u32::MAX),
    )
    .unwrap();
    assert_eq!(
        survivors,
        std::collections::BTreeMap::from([(150, 30), (160, 35), (250, 40), (260, 45)])
    );
}

#[test]
fn late_member_of_live_group_is_recorded() {
    check_late_group_member();
}

fn check_late_group_member() {
    let mut recorded = supervise::Recorded::new(100);
    let first = table_starts(&[(100, 1, 100, 10), (200, 100, 100, 20)]);
    supervise::record_roots(Some(100), &first, &mut recorded);
    let after_exit = table_starts(&[(200, 1, 100, 20), (150, 1, 100, 150), (300, 1, 300, 300)]);
    supervise::record_post_exit(&after_exit, &mut recorded);
    assert!(recorded.pids.contains_key(&150));
    assert!(!recorded.pids.contains_key(&300));
    supervise::record_post_exit(&table_starts(&[]), &mut recorded);
    supervise::record_post_exit(&table_starts(&[(400, 1, 100, 400)]), &mut recorded);
    assert!(!recorded.pids.contains_key(&400));
}

#[test]
fn late_group_descendants_close_in_one_snapshot() {
    check_late_group_descendants_close();
}

fn check_late_group_descendants_close() {
    let mut recorded = supervise::Recorded::new(100);
    let first = table_starts(&[(100, 1, 100, 10), (200, 100, 100, 20)]);
    supervise::record_roots(Some(100), &first, &mut recorded);
    let after_exit = table_starts(&[
        (200, 1, 100, 20),
        (150, 1, 100, 150),
        (160, 150, 160, 160),
        (310, 1, 160, 310),
        (170, 310, 170, 170),
        (330, 1, 170, 330),
        (999, 1, 999, 999),
    ]);
    supervise::record_post_exit(&after_exit, &mut recorded);
    assert_eq!(recorded.pids[&200], 20);
    assert_eq!(recorded.pids[&150], 150);
    assert_eq!(recorded.pids[&160], 160);
    assert_eq!(recorded.pids[&310], 310);
    assert_eq!(recorded.pids[&170], 170);
    assert_eq!(recorded.pids[&330], 330);
    assert!(!recorded.pids.contains_key(&999));
}
