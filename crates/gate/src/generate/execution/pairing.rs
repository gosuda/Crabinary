use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use receipt::capability::Capability;

use crate::failure::Failure;
use crate::generate::process::with;
use crate::manifest::Case;
use crate::run::Pair;

use super::{Tools, pair};

pub(super) fn create(results: Option<&Path>) -> Result<(), Failure> {
    if let Some(directory) = results {
        std::fs::create_dir_all(directory).map_err(|error| Failure::at(directory, error))?;
    }
    Ok(())
}

pub(super) fn drain_queue(
    tools: &Tools,
    queue: &Mutex<VecDeque<&&Case>>,
    tested: &Capability,
    results: Option<&Path>,
    found: &Mutex<Vec<Pair>>,
    failed: &Mutex<Vec<Failure>>,
) {
    while let Some(case) = with(queue, VecDeque::pop_front) {
        let seen = pair(tools, case, tested, results);
        match seen {
            Ok(seen) => with(found, |found| found.push(seen)),
            Err(failure) => with(failed, |failed| failed.push(failure)),
        }
    }
}
