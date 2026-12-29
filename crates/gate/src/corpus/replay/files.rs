use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use platform::artifact::{
    DYNAMIC_LIBRARY_PATH_VARIABLE, dynamic_library_search_path, search_path_entries,
};

use super::super::order::identity;
use super::super::record::{Invocation, path_option};
use super::out_dir;
use super::scripts;
use crate::failure::Failure;

/// The outputs of the replayed units.
#[derive(Default)]
pub(super) struct Files {
    pub(super) scripts: scripts::Outputs,
    /// Reference output directories whose entries must not leak into a replayed process.
    reference_directories: BTreeSet<PathBuf>,
    /// Cargo profile directories that hold uplifted reference artifacts.
    cargo_output_roots: BTreeSet<PathBuf>,
    /// Reference output path to replayed output path.
    paths: BTreeMap<PathBuf, PathBuf>,
    /// The same by the identity of the reference file, for uplifted links.
    identities: BTreeMap<(u64, u64), PathBuf>,
    /// The private output directory of each replayed unit.
    pub(super) directories: Vec<PathBuf>,
}

impl Files {
    pub(super) fn new(reference_directories: BTreeSet<PathBuf>) -> Self {
        let cargo_output_roots = reference_directories
            .iter()
            .filter_map(|reference| cargo_output_root(reference))
            .collect();
        Self {
            reference_directories,
            cargo_output_roots,
            ..Self::default()
        }
    }

    pub(super) fn replaced(&self, path: &Path) -> Option<&PathBuf> {
        if let Some(new) = self.paths.get(path) {
            return Some(new);
        }
        self.identities.get(&identity(path)?)
    }

    /// Maps the recorded unit's files or script directory to its replay outputs.
    pub(super) fn record(&mut self, invocation: &Invocation, own: PathBuf) -> Result<(), Failure> {
        if let Some(script) = &invocation.script {
            return self.scripts.record(&script.out_dir, &own);
        }
        let reference = out_dir(invocation)?;
        let entries = std::fs::read_dir(&own)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|error| Failure::at(&own, error))?;
        for entry in entries {
            let old = reference.join(entry.file_name());
            self.identities
                .extend(identity(&old).map(|found| (found, entry.path())));
            self.paths.insert(old, entry.path());
        }
        self.directories.push(own);
        Ok(())
    }

    fn loader_entry(&self, entry: PathBuf) -> Vec<PathBuf> {
        if self.reference_directories.contains(&entry) || self.cargo_output_roots.contains(&entry) {
            return self.directories.clone();
        }
        vec![entry]
    }

    fn loader_path(&self, value: &OsStr) -> Result<OsString, Failure> {
        let entries = search_path_entries(value)
            .into_iter()
            .flat_map(|entry| self.loader_entry(entry))
            .collect::<Vec<_>>();
        dynamic_library_search_path(&entries)
            .map_err(|error| Failure::tool(format!("dynamic library search path: {error}")))
    }

    fn environment_value(&self, name: &OsStr, value: &OsStr) -> Result<OsString, Failure> {
        if name == OsStr::new(DYNAMIC_LIBRARY_PATH_VARIABLE) {
            return self.loader_path(value);
        }
        Ok(self.replaced(Path::new(value)).map_or_else(
            || self.scripts.redirect(value),
            |new| new.clone().into_os_string(),
        ))
    }

    pub(super) fn environment<'a>(
        &'a self,
        invocation: &'a Invocation,
    ) -> Result<Vec<(&'a OsString, OsString)>, Failure> {
        invocation
            .env
            .iter()
            .map(|(name, value)| Ok((name, self.environment_value(name.as_os_str(), value)?)))
            .collect()
    }

    /// `name=path` of `--extern` with the replayed path.
    pub(super) fn external(&self, value: &OsStr) -> OsString {
        let Some((prefix, path)) = path_option(value) else {
            return value.to_owned();
        };
        let Some(replayed) = self.replaced(&path) else {
            return value.to_owned();
        };
        let mut joined = OsString::from(prefix);
        joined.push(replayed);
        joined
    }
}

fn cargo_output_root(reference: &Path) -> Option<PathBuf> {
    if reference.file_name() == Some(OsStr::new("deps")) {
        return reference.parent().map(Path::to_path_buf);
    }
    let mut ancestors = reference.ancestors();
    let out = ancestors.next()?;
    let _hash = ancestors.next()?;
    let _package = ancestors.next()?;
    let build = ancestors.next()?;
    let profile = ancestors.next()?;
    (out.file_name() == Some(OsStr::new("out")) && build.file_name() == Some(OsStr::new("build")))
        .then(|| profile.to_path_buf())
}
