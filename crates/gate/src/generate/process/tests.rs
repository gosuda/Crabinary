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

#[cfg(target_os = "linux")]
fn shell_status(arguments: &[&str]) -> std::process::ExitStatus {
    Command::new("sh")
        .args(arguments)
        .status()
        .expect("the shell status probe runs")
}

#[test]
#[cfg(target_os = "linux")]
fn a_signalled_child_is_a_timeout_outcome() {
    check_a_signalled_child_is_a_timeout_outcome();
}

#[cfg(target_os = "linux")]
fn check_a_signalled_child_is_a_timeout_outcome() {
    let status = shell_status(&["-c", "kill -TERM $$"]);
    let found = super::outcome(status, super::Lane::ReferenceCode, String::new());
    assert_eq!(found.kind, super::OutcomeKind::Timeout);
    assert_eq!(found.exit_status, 143);
}

#[test]
#[cfg(target_os = "linux")]
fn status_101_is_a_capability_fallback_outcome() {
    check_status_101_is_a_capability_fallback_outcome();
}

#[cfg(target_os = "linux")]
fn check_status_101_is_a_capability_fallback_outcome() {
    let status = shell_status(&["-c", "exit 101"]);
    let found = super::outcome(status, super::Lane::ReferenceCode, String::new());
    assert_eq!(found.kind, super::OutcomeKind::Fallback);
    assert_eq!(found.exit_status, 101);
}

#[test]
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn candidate_prepares_tls_only_for_an_unconfigured_launch() {
    check_candidate_launch();
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn check_candidate_launch() {
    use std::ffi::OsStr;

    let mut child = Command::new("crab");
    super::configure_candidate(&mut child, "ProductCode");
    let setting = |name: &str| {
        child
            .get_envs()
            .find_map(|(key, value)| (key == name).then_some(value))
    };
    let mut expected = Command::new("crab");
    if std::env::var_os("GLIBC_TUNABLES").is_none() {
        platform::process::configure_glibc_optional_static_tls(&mut expected);
    }
    assert_eq!(
        setting("GLIBC_TUNABLES"),
        expected.get_envs().next().map(|(_, value)| value)
    );
    assert_eq!(setting("CRABINARY_TLS_REEXEC"), None);
    assert_eq!(
        setting("CRABINARY_ROLE"),
        Some(Some(OsStr::new("compiler")))
    );
    assert_eq!(
        setting("CRABINARY_FORCE_LANE"),
        Some(Some(OsStr::new("ProductCode")))
    );
    assert_eq!(
        setting("CRABINARY_CANDIDATE_FD"),
        Some(Some(OsStr::new("0")))
    );
}

#[test]
fn recorded_tunables_survive_reference_replay() {
    check_recorded_tunables();
}

fn check_recorded_tunables() {
    let mut child = Command::new("crab");
    child.env_clear().env("GLIBC_TUNABLES", "recorded");
    super::configure_candidate(&mut child, "ReferenceCode");
    let settings: std::collections::BTreeMap<_, _> = child.get_envs().collect();
    let value = |name: &str| settings[std::ffi::OsStr::new(name)].and_then(|v| v.to_str());
    assert_eq!(value("GLIBC_TUNABLES"), Some("recorded"));
    assert_eq!(value("CRABINARY_FORCE_LANE"), Some("ReferenceCode"));
}
