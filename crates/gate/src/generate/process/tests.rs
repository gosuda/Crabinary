//! Tests of the bounded worker pool.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::Duration;
use std::time::Instant;

use super::{Scratch, bounded, run_within};
use crate::failure::Failure;

#[test]
fn results_keep_the_position_of_their_item() {
    check_results_keep_the_position_of_their_item();
}

fn check_results_keep_the_position_of_their_item() {
    let items: Vec<u64> = (0..8).collect();
    let squares = bounded(items, |item| {
        sleep(Duration::from_millis(50 - 5 * item));
        Ok(item * item)
    })
    .unwrap();
    assert_eq!(squares, [0, 1, 4, 9, 16, 25, 36, 49]);
}

#[test]
fn a_failure_stops_no_other_item_and_the_earliest_is_returned() {
    check_a_failure_stops_no_other_item_and_the_earliest_is_returned();
}

fn check_a_failure_stops_no_other_item_and_the_earliest_is_returned() {
    let worked = AtomicUsize::new(0);
    let failure = |item: u64| {
        worked.fetch_add(1, Ordering::SeqCst);
        sleep(Duration::from_millis(5 * item));
        (item != 2 && item != 5)
            .then_some(item)
            .ok_or_else(|| Failure::tool(format!("item {item}")))
    };
    let failure = bounded((0..8).collect::<Vec<u64>>(), failure).unwrap_err();
    assert_eq!(failure.message, "item 2");
    assert_eq!(worked.into_inner(), 8);
}

#[test]
fn a_timed_out_unit_returns_within_its_grace() {
    check_a_timed_out_unit_returns_within_its_grace();
}

fn check_a_timed_out_unit_returns_within_its_grace() {
    let mut command = Command::new("sh");
    command.arg("-c").arg("sleep 8 & sleep 8");
    let started = Instant::now();
    let output = run_within(&mut command, None, Duration::from_millis(200)).unwrap();
    assert!(started.elapsed() < Duration::from_secs(6));
    assert!(!output.status.success());
    assert_eq!(output.stdout, Vec::<u8>::new());
    assert_eq!(output.stderr, Vec::<u8>::new());
}

#[test]
fn a_colliding_acquire_leaves_the_stale_file_unchanged() {
    check_a_colliding_acquire_leaves_the_stale_file_unchanged();
}

fn check_a_colliding_acquire_leaves_the_stale_file_unchanged() {
    let root = Scratch::new("collision-root").unwrap();
    let leaf = root.0.join("stale-leaf");
    std::fs::create_dir(&leaf).unwrap();
    let contents: &[u8] = b"stale object bytes";
    std::fs::write(leaf.join("stale.o"), contents).unwrap();
    assert!(Scratch::acquire(leaf.clone()).is_err());
    assert_eq!(std::fs::read(leaf.join("stale.o")).unwrap(), contents);
}
