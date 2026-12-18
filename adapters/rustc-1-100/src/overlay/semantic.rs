use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crabinary::adapter::{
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
    physical_root: Option<PathBuf>,
    unverified_scope: bool,
    source_aliases: Vec<(PathBuf, PathBuf)>,
    sources: HashMap<PathBuf, SnapshotHash>,
    dependencies: HashMap<PathBuf, SnapshotHash>,
    lookups: HashMap<PathBuf, bool>,
}

impl Inputs {
    fn contains_disk_path(&self, read: &Path, edit: &Path) -> bool {
        let Some(root) = &self.physical_root else {
            return false;
        };
        edit.canonicalize().is_ok_and(|target| {
            target.starts_with(root)
                && (read == edit || read.canonicalize().is_ok_and(|actual| actual == target))
        })
    }

    fn contains_overlay_path(&self, mut read: &Path, mut edit: &Path) -> bool {
        while edit
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            if read.file_name() != edit.file_name() {
                return false;
            }
            let (Some(read_parent), Some(edit_parent)) = (read.parent(), edit.parent()) else {
                return false;
            };
            read = read_parent;
            edit = edit_parent;
        }
        self.contains_disk_path(read, edit)
    }
}

struct OverlayFileLoader {
    inputs: Arc<Mutex<Inputs>>,
    ws_root: PathBuf,
    overlays: Arc<HashMap<PathBuf, Arc<str>>>,
    real: RealFileLoader,
}

impl FileLoader for OverlayFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        let norm = normalize_lexically(&self.ws_root.join(path));
        if self.overlays.contains_key(&norm) {
            return true;
        }
        let exists = self.real.file_exists(path);
        if let Ok(mut inputs) = self.inputs.lock() {
            inputs.lookups.insert(norm, exists);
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
        let overlay = self.overlays.get(&norm);
        let (text, read) = match overlay {
            Some(text) => (text.to_string(), spelling.as_ref()),
            None => (self.real.read_file(path)?, path),
        };
        let hash = SnapshotHash::hash_bytes(text.as_bytes());
        let mut inputs = self
            .inputs
            .lock()
            .map_err(|_| io::Error::other("source tracking failed"))?;
        if !norm.starts_with(normalize_lexically(&self.ws_root))
            || norm
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            inputs.dependencies.insert(norm, hash);
            return Ok(text);
        }
        let local = if overlay.is_some() {
            inputs.contains_overlay_path(read, &norm)
        } else {
            inputs.contains_disk_path(read, &norm)
        };
        if local {
            if read != norm {
                inputs.source_aliases.push((read.to_owned(), norm.clone()));
            }
            inputs.sources.insert(norm, hash);
        } else {
            inputs.unverified_scope = true;
            inputs.dependencies.insert(norm, hash);
        }
        Ok(text)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let norm = normalize_lexically(&self.ws_root.join(path));
        if let Some(text) = self.overlays.get(&norm) {
            return Ok(Arc::from(text.as_bytes()));
        }
        let bytes = self.real.read_binary_file(path)?;
        let hash = SnapshotHash::hash_bytes(&bytes);
        self.inputs
            .lock()
            .map_err(|_| io::Error::other("input tracking failed"))?
            .dependencies
            .insert(norm, hash);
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
        let local = |read: &Path, edit: &Path| {
            if overlays.contains_key(edit) {
                self.inputs.contains_overlay_path(read, edit)
            } else {
                self.inputs.contains_disk_path(read, edit)
            }
        };
        !self.has_errors
            && !self.inputs.unverified_scope
            && self
                .inputs
                .lookups
                .iter()
                .all(|(path, existed)| path.try_exists().is_ok_and(|exists| exists == *existed))
            && self
                .inputs
                .sources
                .iter()
                .chain(&self.inputs.dependencies)
                .all(|(path, expected)| {
                    overlays.contains_key(path)
                        || std::fs::read(path)
                            .is_ok_and(|bytes| SnapshotHash::hash_bytes(&bytes) == *expected)
                })
            && self
                .inputs
                .source_aliases
                .iter()
                .all(|(read, edit)| local(read, edit))
            && self.inputs.sources.keys().all(|path| local(path, path))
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
        let relative = crate_root
            .strip_prefix(normalize_lexically(ws_root))
            .ok()
            .and_then(Path::to_str);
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
        physical_root: ws_root.canonicalize().ok(),
        ..Inputs::default()
    }));
    let loader = OverlayFileLoader {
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
                crabinary::adapter::OverlayQuery::Rename { .. }
            ) && crate::options::may_expand_proc_macros(compiler)
            {
                return;
            }
            let krate = passes::parse(&compiler.sess);
            let (built, _) = create_and_enter_global_ctxt(compiler, krate, |tcx| {
                let _ = tcx.resolver_for_lowering();
                if context.local_document.is_none() {
                    tcx.ensure_ok().analysis(());
                }
                index::extract_semantic_index_from_tcx(
                    tcx,
                    ws_root,
                    context.local_document.as_deref(),
                )
            });
            extracted = Some(built);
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
