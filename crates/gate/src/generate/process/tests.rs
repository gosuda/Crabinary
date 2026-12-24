//! Tests of the bounded worker pool.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::Duration;

use super::bounded;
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
