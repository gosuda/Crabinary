use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crabinary_engine::adapter::{
    AdapterDiagnostic, InlayHintItem, OverlaySpan, SemanticTokenSpan, SnapshotHash,
};
use rustc_driver::catch_fatal_errors;
use rustc_interface::{create_and_enter_global_ctxt, interface, passes};
use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use rustc_session::EarlyDiagCtxt;
use rustc_session::config::{self, Input, OutputTypes};
use rustc_span::source_map::{FileLoader, RealFileLoader};

use super::{SemanticQuery, has_extension_ci, normalize_lexically};
use crate::DEFAULT_SYSROOT;
use crate::compile::{CapturedDiagnostics, DiagCaptureEmitter};

mod index;
mod queries;

#[cfg(test)]
mod tests;

#[derive(Default)]
struct Inputs {
    spellings: Arc<BTreeMap<PathBuf, PathBuf>>,
    workspace: PathBuf,
    local_destinations: HashMap<PathBuf, PathBuf>,
    unverified_sources: HashSet<PathBuf>,
    source_aliases: Vec<(PathBuf, PathBuf)>,
    external_aliases: HashMap<PathBuf, PathBuf>,
    sources: HashMap<PathBuf, SnapshotHash>,
    dependencies: HashMap<PathBuf, SnapshotHash>,
    lookups: HashMap<PathBuf, bool>,
}

const MAX_TARGET_HOPS: usize = 40;

enum TargetResolution {
    Resolved(PathBuf),
    Retry(PathBuf),
}

fn overlay_target(path: &Path) -> Option<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_TARGET_HOPS {
        match resolve_existing(&current)? {
            TargetResolution::Resolved(target) => return Some(target),
            TargetResolution::Retry(next) => current = next,
        }
    }
    None
}

fn resolve_existing(path: &Path) -> Option<TargetResolution> {
    match path.canonicalize() {
        Ok(target) => return Some(TargetResolution::Resolved(target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let mut existing = path;
    while existing
        .symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        existing = existing.parent()?;
    }
    let mut target = loop {
        if let Ok(target) = existing.canonicalize() {
            break target;
        }
        if !existing
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_symlink())
        {
            return None;
        }
        existing = existing.parent()?;
    };
    let suffix: Vec<Component<'_>> = path.strip_prefix(existing).ok()?.components().collect();
    let mut missing = 0_usize;
    for (index, component) in suffix.iter().enumerate() {
        if missing == 0 && !target.is_dir() {
            return None;
        }
        if component == &Component::ParentDir {
            target.pop();
            missing = missing.saturating_sub(1);
            continue;
        }
        target.push(component.as_os_str());
        if missing > 0 {
            missing += 1;
            continue;
        }
        match target.symlink_metadata() {
            Ok(metadata) if metadata.is_symlink() => match target.canonicalize() {
                Ok(canonical) => target = canonical,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Some(TargetResolution::Retry(link_hop(
                        &target,
                        &suffix[index + 1..],
                    )?));
                }
                Err(_) => return None,
            },
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing = 1,
            Err(_) => return None,
        }
    }
    Some(TargetResolution::Resolved(target))
}

fn link_hop(link: &Path, remaining: &[Component<'_>]) -> Option<PathBuf> {
    let target = link.read_link().ok()?;
    let mut resolved = if target.is_absolute() {
        target
    } else {
        link.parent()?.join(target)
    };
    for component in remaining {
        resolved.push(component.as_os_str());
    }
    Some(resolved)
}

pub(super) fn same_overlay_entry(read: &Path, opened: &Path) -> bool {
    read == opened
        || overlay_target(read).is_some_and(|target| overlay_target(opened) == Some(target))
        || (read.file_name() == opened.file_name()
            && read
                .parent()
                .and_then(overlay_target)
                .is_some_and(|parent| opened.parent().and_then(overlay_target) == Some(parent)))
}

pub(super) fn workspace_destination(workspace: &Path, opened: &Path) -> Option<PathBuf> {
    let root = workspace.canonicalize().ok()?;
    overlay_target(opened).filter(|target| target.starts_with(&root))
}

enum Source<'a> {
    Overlay(&'a str),
    Disk,
    Mismatch,
}

fn source_at<'a>(
    overlays: &'a HashMap<PathBuf, Arc<str>>,
    spellings: &BTreeMap<PathBuf, PathBuf>,
    path: &Path,
    key: &Path,
) -> Source<'a> {
    let Some(text) = overlays.get(key) else {
        return Source::Disk;
    };
    let opened = spellings.get(key).map_or(key, PathBuf::as_path);
    if same_overlay_entry(path, opened) {
        Source::Overlay(text)
    } else {
        Source::Mismatch
    }
}

struct OpenDocuments {
    workspace: PathBuf,
    physical_root: Option<PathBuf>,
    by_destination: HashMap<PathBuf, PathBuf>,
}

struct SourceRead<'a> {
    key: Cow<'a, Path>,
    source: Source<'a>,
    destination: Option<PathBuf>,
}

impl OpenDocuments {
    fn capture(
        workspace: &Path,
        overlays: &HashMap<PathBuf, Arc<str>>,
        spellings: &BTreeMap<PathBuf, PathBuf>,
    ) -> Option<Self> {
        use std::collections::hash_map::Entry;

        let mut documents = Self {
            workspace: workspace.to_path_buf(),
            physical_root: workspace.canonicalize().ok(),
            by_destination: HashMap::new(),
        };
        for key in overlays.keys() {
            let opened = spellings.get(key).map_or(key.as_path(), PathBuf::as_path);
            let Some(destination) = documents.destination(opened) else {
                if overlay_target(opened).is_none()
                    && normalize_lexically(opened).starts_with(&documents.workspace)
                {
                    return None;
                }
                continue;
            };
            match documents.by_destination.entry(destination) {
                Entry::Vacant(entry) => {
                    entry.insert(key.clone());
                }
                Entry::Occupied(_) => return None,
            }
        }
        Some(documents)
    }

    fn destination(&self, path: &Path) -> Option<PathBuf> {
        let root = self.physical_root.as_ref()?;
        overlay_target(path).filter(|target| target.starts_with(root))
    }

    fn resolve<'a>(
        &self,
        overlays: &'a HashMap<PathBuf, Arc<str>>,
        spellings: &BTreeMap<PathBuf, PathBuf>,
        path: &'a Path,
    ) -> SourceRead<'a> {
        let mut key = if path.components().any(|c| c == Component::ParentDir) {
            Cow::Owned(normalize_lexically(path))
        } else {
            Cow::Borrowed(path)
        };
        let destination = self.destination(path);
        let mut source = source_at(overlays, spellings, path, &key);
        if !matches!(source, Source::Overlay(_))
            && let Some(target) = &destination
            && let Some(opened) = self.by_destination.get(target)
            && let Some((document, text)) = overlays.get_key_value(opened)
        {
            key = Cow::Borrowed(document);
            source = Source::Overlay(text);
        }
        SourceRead {
            key,
            source,
            destination,
        }
    }
}

struct OverlayFileLoader {
    spellings: Arc<BTreeMap<PathBuf, PathBuf>>,
    inputs: Arc<Mutex<Inputs>>,
    documents: OpenDocuments,
    overlays: Arc<HashMap<PathBuf, Arc<str>>>,
    real: RealFileLoader,
}

impl OverlayFileLoader {
    fn external_projection(
        &self,
        spelling: &Path,
        key: &Path,
        source: &Source<'_>,
    ) -> Option<PathBuf> {
        match source {
            Source::Disk => spelling
                .canonicalize()
                .ok()
                .filter(|path| !self.overlays.contains_key(path)),
            Source::Overlay(_) => same_overlay_entry(spelling, key).then(|| key.to_path_buf()),
            Source::Mismatch => None,
        }
    }
}

impl FileLoader for OverlayFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        let spelling = self.documents.workspace.join(path);
        let read = self
            .documents
            .resolve(&self.overlays, &self.spellings, &spelling);
        let exists = matches!(read.source, Source::Overlay(_)) || self.real.file_exists(&spelling);
        if let Ok(mut inputs) = self.inputs.lock() {
            inputs.lookups.insert(spelling, exists);
        }
        exists
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let spelling = if path.is_absolute() {
            Cow::Borrowed(path)
        } else {
            Cow::Owned(self.documents.workspace.join(path))
        };
        let SourceRead {
            key,
            source,
            destination,
        } = self
            .documents
            .resolve(&self.overlays, &self.spellings, &spelling);
        let text = match source {
            Source::Overlay(text) if destination.is_some() => text.to_owned(),
            Source::Overlay(_) | Source::Disk | Source::Mismatch => {
                self.real.read_file(&spelling)?
            }
        };
        let hash = SnapshotHash::hash_bytes(text.as_bytes());
        let mut inputs = self
            .inputs
            .lock()
            .map_err(|_| io::Error::other("source tracking failed"))?;
        if destination.is_none() {
            if matches!(source, Source::Overlay(_)) {
                inputs.unverified_sources.insert(key.into_owned());
            } else if spelling != key || self.spellings.contains_key(key.as_ref()) {
                if let Some(path) = self.external_projection(&spelling, &key, &source) {
                    inputs.external_aliases.insert(spelling.to_path_buf(), path);
                } else {
                    inputs.unverified_sources.insert(key.into_owned());
                }
            }
            inputs.dependencies.insert(spelling.into_owned(), hash);
        } else if !matches!(source, Source::Mismatch)
            && let Some(target) = destination
            && (spelling == key || overlay_target(&key).as_ref() == Some(&target))
        {
            let edit = match key {
                Cow::Borrowed(path) => normalize_lexically(path),
                Cow::Owned(path) => path,
            };
            if spelling.as_os_str() != edit.as_os_str() {
                inputs
                    .source_aliases
                    .push((spelling.to_path_buf(), edit.clone()));
            }
            inputs.sources.insert(edit, hash);
            inputs
                .local_destinations
                .insert(spelling.into_owned(), target);
        } else {
            inputs
                .unverified_sources
                .insert(normalize_lexically(&spelling));
            inputs.dependencies.insert(spelling.into_owned(), hash);
        }
        Ok(text)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let spelling = self.documents.workspace.join(path);
        let read = self
            .documents
            .resolve(&self.overlays, &self.spellings, &spelling);
        let unverified = read.destination.is_none() && matches!(read.source, Source::Overlay(_));
        let bytes = match read.source {
            Source::Overlay(text) if read.destination.is_some() => Arc::from(text.as_bytes()),
            Source::Overlay(_) | Source::Disk | Source::Mismatch => {
                self.real.read_binary_file(&spelling)?
            }
        };
        let hash = SnapshotHash::hash_bytes(&bytes);
        let mut inputs = self
            .inputs
            .lock()
            .map_err(|_| io::Error::other("input tracking failed"))?;
        if unverified {
            inputs
                .unverified_sources
                .insert(normalize_lexically(&spelling));
        }
        if let Some(target) = read.destination {
            inputs.local_destinations.insert(spelling.clone(), target);
        }
        inputs.dependencies.insert(spelling, hash);
        Ok(bytes)
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        Ok(self.documents.workspace.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DefTargetKey {
    Def(u128),
    Local(rustc_hir::HirId),
}

#[derive(PartialEq, Eq)]
struct Occurrence {
    target: DefTargetKey,
    shorthand: bool,
}

#[derive(Clone, Debug)]
struct ResolvedDefInfo {
    name: String,
    kind: u8,
    hover: String,
    def_span: OverlaySpan,
    container: Option<String>,
    is_workspace_local: bool,
    params: Vec<(String, String)>,
}

struct CallSite {
    span: OverlaySpan,
    target: DefTargetKey,
    arguments: Vec<std::ops::Range<u32>>,
    first_parameter: usize,
}

#[derive(Clone, Debug)]
struct HoverEntry {
    span: OverlaySpan,
    contents: String,
}

struct BodyScope {
    span: OverlaySpan,
    module: u128,
    capture_parent: Option<usize>,
    bindings: Vec<(OverlaySpan, DefTargetKey)>,
}

#[derive(Default)]
pub(super) struct SemanticIndex {
    inputs: Inputs,
    has_errors: bool,
    unknown_target: bool,
    untrusted_macro_seen: bool,
    diagnostics: Vec<AdapterDiagnostic>,
    defs: HashMap<DefTargetKey, ResolvedDefInfo>,
    occurrences: BTreeMap<String, BTreeMap<(u32, u32), Occurrence>>,
    ambiguous: HashMap<String, HashSet<(u32, u32)>>,
    hovers: Vec<HoverEntry>,
    call_sites: Vec<CallSite>,
    unmapped: HashSet<DefTargetKey>,
    shorthand: HashSet<DefTargetKey>,
    field_sites: HashMap<String, HashSet<(u32, u32)>>,
    bodies: Vec<BodyScope>,
    modules: HashMap<u128, Vec<(String, DefTargetKey)>>,
    receivers: Vec<(OverlaySpan, Vec<DefTargetKey>)>,
    tokens_by_file: HashMap<String, Vec<SemanticTokenSpan>>,
    hints_by_file: HashMap<PathBuf, Vec<InlayHintItem>>,
}

impl SemanticIndex {
    pub(super) fn destinations_current(&self) -> bool {
        let pins = &self.inputs.local_destinations;
        pins.iter()
            .all(|(read, target)| overlay_target(read).as_ref() == Some(target))
            && self.inputs.source_aliases.iter().all(|(read, edit)| {
                pins.get(read)
                    .is_some_and(|target| overlay_target(edit).as_ref() == Some(target))
            })
    }

    pub(super) fn sources_verified(&self) -> bool {
        self.inputs.unverified_sources.is_empty()
    }

    pub(super) fn current(&self, overlays: &HashMap<PathBuf, Arc<str>>) -> bool {
        if self.has_errors || !self.inputs.unverified_sources.is_empty() {
            return false;
        }
        let Some(documents) =
            OpenDocuments::capture(&self.inputs.workspace, overlays, &self.inputs.spellings)
        else {
            return false;
        };
        let input_is_current = |path: &Path, expected: SnapshotHash, source: Source<'_>| {
            if let Source::Overlay(text) = source {
                return (overlays.contains_key(path) && !self.inputs.spellings.contains_key(path))
                    || SnapshotHash::hash_bytes(text.as_bytes()) == expected;
            }
            std::fs::read(path).is_ok_and(|bytes| SnapshotHash::hash_bytes(&bytes) == expected)
        };
        self.inputs.lookups.iter().all(|(path, existed)| {
            let read = documents.resolve(overlays, &self.inputs.spellings, path);
            if matches!(read.source, Source::Overlay(_)) {
                *existed
            } else {
                path.try_exists().is_ok_and(|exists| exists == *existed)
            }
        }) && self.inputs.sources.iter().all(|(path, expected)| {
            let read = documents.resolve(overlays, &self.inputs.spellings, path);
            read.key.as_ref() == path
                && read.destination.is_some()
                && !matches!(read.source, Source::Mismatch)
                && input_is_current(path, *expected, read.source)
        }) && self.inputs.source_aliases.iter().all(|(spelling, edit)| {
            let read = documents.resolve(overlays, &self.inputs.spellings, spelling);
            read.key.as_ref() == edit && !matches!(read.source, Source::Mismatch)
        }) && self.inputs.external_aliases.iter().all(|(read, file)| {
            same_overlay_entry(read, file)
                && !matches!(
                    source_at(overlays, &self.inputs.spellings, read, file),
                    Source::Mismatch
                )
        }) && self.inputs.dependencies.iter().all(|(path, expected)| {
            let read = documents.resolve(overlays, &self.inputs.spellings, path);
            input_is_current(path, *expected, read.source)
        }) && self.destinations_current()
    }

    fn record_occurrence(&mut self, span: &OverlaySpan, target: DefTargetKey, shorthand: bool) {
        use std::collections::btree_map::Entry;
        if shorthand {
            self.shorthand.insert(target);
        }
        let occurrence = Occurrence { target, shorthand };
        let file = self.occurrences.entry(span.file.clone()).or_default();
        match file.entry((span.byte_start, span.byte_end)) {
            Entry::Vacant(slot) => {
                slot.insert(occurrence);
            }
            Entry::Occupied(slot) if slot.get() != &occurrence => {
                self.unmapped.insert(target);
                self.ambiguous
                    .entry(span.file.clone())
                    .or_default()
                    .insert((span.byte_start, span.byte_end));
            }
            Entry::Occupied(_) => {}
        }
    }

    fn ambiguous_at(&self, file: &str, offset: u32) -> bool {
        self.ambiguous.get(file).is_some_and(|sites| {
            sites
                .iter()
                .any(|&(start, end)| start <= offset && offset <= end)
        })
    }
}

fn semantic_arguments(query: &SemanticQuery<'_>) -> (Vec<String>, bool) {
    let rustc_args = query.request.rustc_args;
    let crate_root = &query.key.crate_root;
    let ws_root = query.workspace;
    let mut argv = vec![crate_root.display().to_string()];
    let mut has_edition = false;
    let mut has_crate_type = false;
    for arg in rustc_args.iter() {
        has_edition |= arg.starts_with("--edition");
        has_crate_type |= arg.starts_with("--crate-type") || arg == "--test";
        if !has_extension_ci(arg, "rs") {
            argv.push(arg.to_owned());
        }
    }
    if !has_edition {
        argv.push("--edition=2024".to_owned());
    }
    let mut unknown_target = false;
    if !has_crate_type {
        let normalized = normalize_lexically(crate_root);
        let relative = normalized.strip_prefix(ws_root).ok().and_then(Path::to_str);
        let crate_type = match relative {
            Some("main.rs" | "src/main.rs") => "bin",
            Some("lib.rs" | "src/lib.rs") => "lib",
            _ => {
                unknown_target = true;
                "lib"
            }
        };
        argv.push(format!("--crate-type={crate_type}"));
    }
    argv.push("--sysroot".to_owned());
    argv.push(DEFAULT_SYSROOT.to_owned());
    (argv, unknown_target)
}

pub(super) fn build_semantic_index(
    query: &SemanticQuery<'_>,
    overlays: Arc<HashMap<PathBuf, Arc<str>>>,
) -> Option<SemanticIndex> {
    let ws_root = query.workspace;
    let context = query.key;
    let crate_root = &context.crate_root;
    let documents = OpenDocuments::capture(ws_root, &overlays, &context.overlay_spellings)?;
    let untrusted_macro = !context.trusted && overlays_contain_macros(&overlays);

    let (argv, unknown_target) = semantic_arguments(query);

    let diag_sink = Arc::new(Mutex::new(CapturedDiagnostics::default()));
    let diags_for_psess = Arc::clone(&diag_sink);
    let inputs = Arc::new(Mutex::new(Inputs {
        spellings: Arc::clone(&context.overlay_spellings),
        workspace: ws_root.to_path_buf(),
        ..Inputs::default()
    }));
    let loader = OverlayFileLoader {
        spellings: Arc::clone(&context.overlay_spellings),
        inputs: Arc::clone(&inputs),
        documents,
        overlays,
        real: RealFileLoader,
    };

    let mut extracted: Option<SemanticIndex> = None;
    let _ = catch_fatal_errors(|| {
        let mut early_dcx = EarlyDiagCtxt::new(config::ErrorOutputType::default());
        let rustc_driver::HandledOptions::Normal(matches) =
            rustc_driver::handle_options(&early_dcx, &argv)
        else {
            return;
        };
        let mut opts = config::build_session_options(&mut early_dcx, &matches);
        opts.unstable_opts.no_codegen = true;
        opts.output_types = OutputTypes::new(&[]);

        let config = interface::Config {
            opts,
            crate_cfg: matches.opt_strs("cfg"),
            crate_check_cfg: matches.opt_strs("check-cfg"),
            input: Input::File(crate_root.clone()),
            output_file: None,
            output_dir: None,
            ice_file: None,
            file_loader: Some(Box::new(loader)),
            lint_caps: HashMap::default(),
            psess_created: Some(Box::new(move |psess| {
                let sm = psess.clone_source_map();
                psess
                    .dcx()
                    .set_emitter(Box::new(DiagCaptureEmitter::new(Some(sm), diags_for_psess)));
            })),
            track_state: None,
            register_lints: None,
            override_queries: None,
            extra_symbols: Vec::new(),
            make_codegen_backend: None,
            using_internal_features: &rustc_driver::USING_INTERNAL_FEATURES,
        };

        interface::run_compiler(config, |compiler| {
            if matches!(
                query.request.query,
                crabinary_engine::adapter::OverlayQuery::Rename { .. }
            ) && crate::options::may_expand_proc_macros(compiler)
            {
                return;
            }
            let krate = passes::parse(&compiler.sess);
            let (built, _) = create_and_enter_global_ctxt(compiler, krate, |tcx| {
                index::extract_semantic_index_from_tcx(tcx, query, &inputs)
            });
            extracted = built;
        });
    });

    let mut index = if let Some(mut built) = extracted {
        if let Ok(mut sources) = inputs.lock() {
            built.inputs = std::mem::take(&mut *sources);
        }
        built
    } else {
        SemanticIndex {
            has_errors: true,
            ..SemanticIndex::default()
        }
    };
    index.unknown_target = unknown_target;
    index.untrusted_macro_seen |= untrusted_macro;
    if let Ok(guard) = diag_sink.lock() {
        index.has_errors |= guard.has_errors || guard.diagnostics.iter().any(|d| d.severity == 1);
        index.diagnostics.clone_from(&guard.diagnostics);
    }
    Some(index)
}

fn overlays_contain_macros(overlays: &HashMap<PathBuf, Arc<str>>) -> bool {
    overlays.values().any(|text| {
        if text.contains("#[derive(") {
            return true;
        }
        if !text.contains('!') {
            return false;
        }
        let mut previous_ident = false;
        tokenize(text, FrontmatterAllowed::No).any(|token| {
            let invocation = previous_ident && matches!(token.kind, TokenKind::Bang);
            previous_ident = matches!(token.kind, TokenKind::Ident);
            invocation
        })
    })
}
