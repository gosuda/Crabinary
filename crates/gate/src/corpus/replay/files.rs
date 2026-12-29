use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use platform::artifact::{
    DYNAMIC_LIBRARY_PATH_VARIABLE, dynamic_library_search_path, search_path_entries,
};

use super::super::artifacts::{
    ArtifactHint, ArtifactMap, insert_artifact, lookup_artifact, lookup_env, unit_meta,
};
use super::super::record::{Invocation, path_option};
use super::out_dir;
use super::scripts;
use crate::failure::Failure;

/// The outputs of the replayed units.
#[derive(Default)]
pub(in crate::corpus) struct Files {
    pub(super) scripts: scripts::Outputs,
    /// Reference output directories whose entries must not leak into a replayed process.
    reference_directories: BTreeSet<PathBuf>,
    /// Cargo profile directories that hold uplifted reference artifacts.
    cargo_output_roots: BTreeSet<PathBuf>,
    /// Reference output files mapped by path, hard-link identity, or copy metadata.
    pub(in crate::corpus) artifacts: ArtifactMap<PathBuf>,
    /// The private output directory of each replayed unit.
    pub(super) directories: Vec<PathBuf>,
}

impl Files {
    pub(in crate::corpus) fn new(reference_directories: BTreeSet<PathBuf>) -> Self {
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
        lookup_artifact(&self.artifacts, path, ArtifactHint::default())
    }

    pub(super) fn replaced_with_hint(
        &self,
        path: &Path,
        hint: ArtifactHint<'_>,
    ) -> Option<&PathBuf> {
        lookup_artifact(&self.artifacts, path, hint)
    }

    /// Maps the recorded unit's files or script directory to its replay outputs.
    pub(in crate::corpus) fn record(
        &mut self,
        invocation: &Invocation,
        own: PathBuf,
    ) -> Result<(), Failure> {
        if let Some(script) = &invocation.script {
            return self.scripts.record(&script.out_dir, &own);
        }
        let reference = out_dir(invocation)?;
        let meta = unit_meta(invocation);
        let entries = std::fs::read_dir(&own)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|error| Failure::at(&own, error))?;
        for entry in entries {
            let old = reference.join(entry.file_name());
            insert_artifact(&mut self.artifacts, old, &meta, entry.path());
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

    fn environment_value(
        &self,
        name: &OsStr,
        value: &OsStr,
        manifest_dir: Option<&Path>,
    ) -> Result<OsString, Failure> {
        if name == OsStr::new(DYNAMIC_LIBRARY_PATH_VARIABLE) {
            return self.loader_path(value);
        }
        Ok(
            lookup_env(&self.artifacts, name, value, manifest_dir).map_or_else(
                || self.scripts.redirect(value),
                |new| new.clone().into_os_string(),
            ),
        )
    }

    pub(super) fn environment<'a>(
        &'a self,
        invocation: &'a Invocation,
    ) -> Result<Vec<(&'a OsString, OsString)>, Failure> {
        let manifest_dir = invocation.env_value("CARGO_MANIFEST_DIR").map(Path::new);
        invocation
            .env
            .iter()
            .map(|(name, value)| {
                Ok((
                    name,
                    self.environment_value(name.as_os_str(), value, manifest_dir)?,
                ))
            })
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
