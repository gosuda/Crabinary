use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use serde::{Deserialize, Serialize};

use crate::failure::{Failure, read};
use crate::generate::process::with;
use crate::manifest::Case;
use crate::run::{Outcome, Pair};

use super::{Candidate, Tools, observe_live, permitted_for_case};

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    id: String,
    digest: Digest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lock_digest: Option<Digest>,
    tested: Capability,
    permitted: Vec<Capability>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultFile {
    key: Key,
    reference: Outcome,
    candidate: Outcome,
}

struct SharedWork<'a> {
    tools: &'a Tools,
    corpus_dir: &'a Path,
    queue: Mutex<VecDeque<&'a Case>>,
    tested: &'a Capability,
    results: Option<&'a Path>,
    found: Mutex<Vec<Pair>>,
    failed: Mutex<Vec<Failure>>,
}

fn decode<T: Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    bytes: &[u8],
) -> Result<T, Failure> {
    canonical::from_slice(bytes).map_err(|error| Failure::at(path, error))
}

fn result_key(case: &Case, candidate: &Candidate<'_>) -> Result<(Key, String), Failure> {
    let key = Key {
        id: case.id.clone(),
        digest: case.digest,
        lock_digest: case.lock_digest,
        tested: candidate.tested.clone(),
        permitted: candidate.permitted.to_vec(),
    };
    let name =
        Digest::of(&canonical::to_vec(&key).map_err(|error| Failure::tool(error.to_string()))?)
            .to_hex();
    Ok((key, name))
}

fn cached_pair(
    case: &Case,
    key: &Key,
    name: &str,
    results: Option<&Path>,
) -> Result<Option<Pair>, Failure> {
    let Some(directory) = results else {
        return Ok(None);
    };
    let path = directory.join(name);
    if !path.exists() {
        return Ok(None);
    }
    let file: ResultFile = decode(&path, &read(&path)?)?;
    if &file.key != key {
        return Err(Failure::at(&path, "the result holds another object"));
    }
    Ok(Some(Pair {
        id: case.id.clone(),
        reference: file.reference,
        candidate: file.candidate,
    }))
}

fn store_result(
    results: Option<&Path>,
    name: &str,
    key: Key,
    reference: &Outcome,
    product: &Outcome,
) -> Result<(), Failure> {
    let Some(directory) = results else {
        return Ok(());
    };
    let file = ResultFile {
        key,
        reference: reference.clone(),
        candidate: product.clone(),
    };
    let path = directory.join(name);
    let temporary = directory.join(format!(
        ".{name}.tmp-{}",
        platform::process::current_process_id()
    ));
    std::fs::write(
        &temporary,
        canonical::to_vec(&file).map_err(|error| Failure::at(&path, error))?,
    )
    .and_then(|()| std::fs::rename(&temporary, &path))
    .map_err(|error| Failure::at(&path, error))?;
    Ok(())
}

fn pair(
    tools: &Tools,
    corpus_dir: &Path,
    case: &Case,
    tested: &Capability,
    results: Option<&Path>,
) -> Result<Pair, Failure> {
    let permitted = permitted_for_case(case, tested, false);
    let candidate = Candidate {
        tested,
        permitted: &permitted,
    };
    let line = candidate.line()?;
    let (key, name) = result_key(case, &candidate)?;
    if let Some(cached) = cached_pair(case, &key, &name, results)? {
        return Ok(cached);
    }
    let (reference, product) = observe_live(tools, corpus_dir, case, line)?;
    store_result(results, &name, key, &reference, &product)?;
    Ok(Pair {
        id: case.id.clone(),
        reference,
        candidate: product,
    })
}

fn create(results: Option<&Path>) -> Result<(), Failure> {
    if let Some(directory) = results {
        std::fs::create_dir_all(directory).map_err(|error| Failure::at(directory, error))?;
    }
    Ok(())
}

fn drain_queue(work: &SharedWork<'_>) {
    while let Some(case) = with(&work.queue, VecDeque::pop_front) {
        match pair(work.tools, work.corpus_dir, case, work.tested, work.results) {
            Ok(seen) => with(&work.found, |found| found.push(seen)),
            Err(failure) => with(&work.failed, |failed| failed.push(failure)),
        }
    }
}

fn spawn_workers(work: &SharedWork<'_>, workers: usize) {
    let runner = || drain_queue(work);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(runner);
        }
    });
}

pub(super) fn run_all(
    tools: &Tools,
    corpus_dir: &Path,
    cases: &[&Case],
    tested: &Capability,
    results: Option<&Path>,
) -> Result<Vec<Pair>, Failure> {
    create(results)?;
    let work = SharedWork {
        tools,
        corpus_dir,
        queue: Mutex::new(cases.iter().copied().collect::<VecDeque<_>>()),
        tested,
        results,
        found: Mutex::new(Vec::new()),
        failed: Mutex::new(Vec::new()),
    };
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    spawn_workers(&work, workers);
    with(&work.failed, Vec::pop).map_or(Ok(()), Err)?;
    let mut seen = with(&work.found, std::mem::take);
    seen.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    Ok(seen)
}
