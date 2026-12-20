use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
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
    physical_root: Option<PathBuf>,
    unverified_sources: HashSet<PathBuf>,
    source_aliases: Vec<(PathBuf, PathBuf)>,
    external_aliases: HashMap<PathBuf, PathBuf>,
    sources: HashMap<PathBuf, SnapshotHash>,
    dependencies: HashMap<PathBuf, SnapshotHash>,
    lookups: HashMap<PathBuf, bool>,
}

fn disk_target(read: &Path, edit: &Path) -> Option<PathBuf> {
    let target = edit.canonicalize().ok()?;
    (read == edit || read.canonicalize().is_ok_and(|actual| actual == target)).then_some(target)
}

fn overlay_target(mut read: &Path, mut edit: &Path) -> Option<PathBuf> {
    while edit
        .symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        if read.file_name() != edit.file_name() {
            return None;
        }
        read = read.parent()?;
        edit = edit.parent()?;
    }
    disk_target(read, edit)
}

fn overlay_parent(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let mut existing = parent;
    while existing
        .symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        existing = existing.parent()?;
    }
    let physical = existing.canonicalize().ok()?;
    if existing == parent {
        return Some(physical);
    }
    Some(normalize_lexically(
        &physical.join(parent.strip_prefix(existing).ok()?),
    ))
}

pub(super) fn same_overlay_entry(read: &Path, opened: &Path) -> bool {
    read == opened
        || disk_target(read, opened).is_some()
        || (read.file_name() == opened.file_name()
            && overlay_parent(read).is_some_and(|parent| overlay_parent(opened) == Some(parent)))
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

fn overlay_at<'a>(
    overlays: &'a HashMap<PathBuf, Arc<str>>,
    spellings: &BTreeMap<PathBuf, PathBuf>,
    path: &Path,
) -> Option<&'a str> {
    let normalized;
    let key = if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        normalized = normalize_lexically(path);
        normalized.as_path()
    } else {
        path
    };
    match source_at(overlays, spellings, path, key) {
        Source::Overlay(text) => Some(text),
        Source::Disk | Source::Mismatch => None,
    }
}

impl Inputs {
    fn local_source(
        &self,
        read: &Path,
        edit: &Path,
        overlays: &HashMap<PathBuf, Arc<str>>,
    ) -> bool {
        let Some(root) = &self.physical_root else {
            return false;
        };
        let target = if overlays.contains_key(edit) {
            overlay_target(read, edit)
        } else {
            disk_target(read, edit)
        };
        target.is_some_and(|path| path.starts_with(root))
    }
}

struct OverlayFileLoader {
    spellings: Arc<BTreeMap<PathBuf, PathBuf>>,
    inputs: Arc<Mutex<Inputs>>,
    ws_root: PathBuf,
    overlays: Arc<HashMap<PathBuf, Arc<str>>>,
    real: RealFileLoader,
}

impl FileLoader for OverlayFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        let spelling = self.ws_root.join(path);
        let exists = overlay_at(&self.overlays, &self.spellings, &spelling).is_some()
            || self.real.file_exists(&spelling);
        if let Ok(mut inputs) = self.inputs.lock() {
            inputs.lookups.insert(spelling, exists);
        }
        exists
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let spelling = if path.is_absolute() {
            std::borrow::Cow::Borrowed(path)
        } else {
            std::borrow::Cow::Owned(self.ws_root.join(path))
        };
        let norm = normalize_lexically(&spelling);
        let source = source_at(&self.overlays, &self.spellings, &spelling, &norm);
        let text = match source {
            Source::Overlay(text) => text.to_owned(),
            Source::Disk | Source::Mismatch => self.real.read_file(&spelling)?,
        };
        let hash = SnapshotHash::hash_bytes(text.as_bytes());
        let mut inputs = self
            .inputs
            .lock()
            .map_err(|_| io::Error::other("source tracking failed"))?;
        if !norm.starts_with(&self.ws_root) {
            if spelling.as_ref() != norm || self.spellings.contains_key(&norm) {
                let projected = match source {
                    Source::Disk => spelling
                        .canonicalize()
                        .ok()
                        .filter(|path| !self.overlays.contains_key(path)),
                    Source::Overlay(_) => {
                        same_overlay_entry(&spelling, &norm).then(|| norm.clone())
                    }
                    Source::Mismatch => None,
                };
                if let Some(path) = projected {
                    inputs.external_aliases.insert(spelling.to_path_buf(), path);
                } else {
                    inputs.unverified_sources.insert(norm);
                }
            }
            inputs.dependencies.insert(spelling.into_owned(), hash);
        } else if !matches!(source, Source::Mismatch)
            && inputs.local_source(&spelling, &norm, &self.overlays)
        {
            if spelling.as_ref() != norm {
                inputs
                    .source_aliases
                    .push((spelling.into_owned(), norm.clone()));
            }
            inputs.sources.insert(norm, hash);
        } else {
            inputs.unverified_sources.insert(norm);
            inputs.dependencies.insert(spelling.into_owned(), hash);
        }
        Ok(text)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let spelling = self.ws_root.join(path);
        let bytes = match overlay_at(&self.overlays, &self.spellings, &spelling) {
            Some(text) => Arc::from(text.as_bytes()),
            None => self.real.read_binary_file(&spelling)?,
        };
        let hash = SnapshotHash::hash_bytes(&bytes);
        self.inputs
            .lock()
            .map_err(|_| io::Error::other("input tracking failed"))?
            .dependencies
            .insert(spelling, hash);
        Ok(bytes)
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        Ok(self.ws_root.clone())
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
    pub(super) fn current(&self, overlays: &HashMap<PathBuf, Arc<str>>) -> bool {
        let input_is_current = |path: &Path, expected: SnapshotHash, overlay: Option<&str>| {
            if let Some(text) = overlay {
                return (overlays.contains_key(path) && !self.inputs.spellings.contains_key(path))
                    || SnapshotHash::hash_bytes(text.as_bytes()) == expected;
            }
            std::fs::read(path).is_ok_and(|bytes| SnapshotHash::hash_bytes(&bytes) == expected)
        };
        !self.has_errors
            && self.inputs.unverified_sources.is_empty()
            && self.inputs.lookups.iter().all(|(path, existed)| {
                if overlay_at(overlays, &self.inputs.spellings, path).is_some() {
                    *existed
                } else {
                    path.try_exists().is_ok_and(|exists| exists == *existed)
                }
            })
            && self.inputs.sources.iter().all(|(path, expected)| {
                match source_at(overlays, &self.inputs.spellings, path, path) {
                    Source::Overlay(text) => input_is_current(path, *expected, Some(text)),
                    Source::Disk => input_is_current(path, *expected, None),
                    Source::Mismatch => false,
                }
            })
            && self.inputs.external_aliases.iter().all(|(read, file)| {
                same_overlay_entry(read, file)
                    && !matches!(
                        source_at(overlays, &self.inputs.spellings, read, file),
                        Source::Mismatch
                    )
            })
            && self.inputs.dependencies.iter().all(|(path, expected)| {
                let overlay = overlay_at(overlays, &self.inputs.spellings, path);
                input_is_current(path, *expected, overlay)
            })
            && self
                .inputs
                .source_aliases
                .iter()
                .all(|(read, edit)| self.inputs.local_source(read, edit, overlays))
            && self
                .inputs
                .sources
                .keys()
                .all(|path| self.inputs.local_source(path, path, overlays))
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
) -> SemanticIndex {
    let ws_root = query.workspace;
    let context = query.key;
    let crate_root = &context.crate_root;
    let untrusted_macro = !context.trusted && overlays_contain_macros(&overlays);

    let (argv, unknown_target) = semantic_arguments(query);

    let diag_sink = Arc::new(Mutex::new(CapturedDiagnostics::default()));
    let diags_for_psess = Arc::clone(&diag_sink);
    let inputs = Arc::new(Mutex::new(Inputs {
        spellings: Arc::clone(&context.overlay_spellings),
        physical_root: ws_root.canonicalize().ok(),
        ..Inputs::default()
    }));
    let loader = OverlayFileLoader {
        spellings: Arc::clone(&context.overlay_spellings),
        inputs: Arc::clone(&inputs),
        ws_root: ws_root.to_path_buf(),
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
    index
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
