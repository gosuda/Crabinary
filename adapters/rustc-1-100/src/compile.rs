//! Saved-disk unit compilation driver, `SealedReadLog` capture, and SVH repacking.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::mem::DropGuard;
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crabinary_engine::adapter::{
    AdapterDiagnostic, AdapterResponse, CodegenPath, CompileUnitRequest, CompiledResponse,
    DepReadEntry, DepReadKind, FallbackReason, I09Summary, I10Summary, SealedReadLog, SnapshotHash,
};
use crabinary_engine::error::CrabinaryError;
use rustc_driver::catch_fatal_errors;
use rustc_errors::annotate_snippet_emitter_writer::AnnotateSnippetEmitter;
use rustc_errors::emitter::{Destination, Emitter, OutputTheme};
use rustc_errors::formatting::format_diag_message;
use rustc_errors::json::JsonEmitter;
use rustc_errors::{DiagInner, Level as DiagLevel};
use rustc_interface::{Linker, create_and_enter_global_ctxt, interface, passes};
use rustc_middle::util::Providers;
use rustc_session::config::{self, ErrorOutputType, Input};
use rustc_session::parse::ParseSess;
use rustc_session::{EarlyDiagCtxt, Session};
use rustc_span::FileName;
use rustc_span::source_map::{FileLoader, RealFileLoader, SourceMap};

use crate::mir_passes::{
    ActiveMirPolicyGuard, apply_dev_policy_session_pins, observe, override_queries,
};
use crate::options;
use crate::outputs::Outputs;
use crate::svh::{compute_i09_summary, compute_i10_summary};
use crate::{DEFAULT_SYSROOT, RedirectStderr};
use crabinary_engine::wire::{DEFAULT_MAX_FRAME_BYTES, StrListView};

static COMPILE_LOCK: Mutex<()> = Mutex::new(());
const ENV_BARRIER: &str = "rustc-environment";

/// Captured structured diagnostics and rendered stderr text from an in-process `rustc` run.
#[derive(Default)]
pub struct CapturedDiagnostics {
    /// Structured diagnostics with UTF-8 byte spans.
    pub diagnostics: Vec<AdapterDiagnostic>,
    /// Human-readable rendered diagnostic lines.
    pub stderr_text: String,
    /// `true` if any fatal, bug, or error diagnostic was emitted.
    pub has_errors: bool,
}

/// Custom `rustc_errors::Emitter` capturing diagnostics in-memory without writing to stdio.
pub struct DiagCaptureEmitter {
    sm: Option<Arc<SourceMap>>,
    sink: Arc<Mutex<CapturedDiagnostics>>,
}

impl DiagCaptureEmitter {
    /// Creates a diagnostic capture emitter bound to `sm` and `sink`.
    pub fn new(sm: Option<Arc<SourceMap>>, sink: Arc<Mutex<CapturedDiagnostics>>) -> Self {
        Self { sm, sink }
    }
}

impl Emitter for DiagCaptureEmitter {
    fn emit_diagnostic(&mut self, diag: DiagInner) {
        let severity = match diag.level() {
            DiagLevel::Bug | DiagLevel::DelayedBug | DiagLevel::Fatal | DiagLevel::Error => 1,
            DiagLevel::Warning(_) => 2,
            DiagLevel::Note | DiagLevel::Help | DiagLevel::FailureNote => 3,
        };
        let code = diag.code.map(|c| c.to_string());
        let message = diag
            .messages
            .iter()
            .map(|(msg, _)| format_diag_message(msg, &diag.args).into_owned())
            .collect::<Vec<_>>()
            .join(" ");

        let (file, byte_start, byte_end) = self.extract_primary_span(&diag);
        if let Ok(mut guard) = self.sink.lock() {
            if severity == 1 {
                guard.has_errors = true;
            }
            if let Some(ref code_str) = code {
                let _ = writeln!(guard.stderr_text, "error[{code_str}]: {message}");
            } else {
                let _ = writeln!(guard.stderr_text, "{message}");
            }
            guard.diagnostics.push(AdapterDiagnostic {
                code,
                severity,
                message,
                file,
                byte_start,
                byte_end,
            });
        }
    }

    fn source_map(&self) -> Option<&SourceMap> {
        self.sm.as_deref()
    }
}

impl DiagCaptureEmitter {
    fn extract_primary_span(&self, diag: &DiagInner) -> (String, u32, u32) {
        let Some(sm) = self.sm.as_deref() else {
            return (String::new(), 0, 0);
        };
        let Some(span) = diag.span.primary_span() else {
            return (String::new(), 0, 0);
        };
        if span.is_dummy() {
            return (String::new(), 0, 0);
        }
        let lo = sm.lookup_byte_offset(span.lo());
        let hi = sm.lookup_byte_offset(span.hi());
        let path = lo.sf.name.prefer_local_unconditionally().to_string();
        let start = lo.sf.original_relative_byte_pos(span.lo()).0;
        let end = if lo.sf.stable_id == hi.sf.stable_id && hi.pos.0 >= lo.pos.0 {
            hi.sf.original_relative_byte_pos(span.hi()).0
        } else {
            start
        };
        (path, start, end)
    }
}

const MAX_DIAGNOSTIC_BYTES: usize = DEFAULT_MAX_FRAME_BYTES / 2;

#[derive(Default)]
struct DiagnosticBuffer {
    bytes: Vec<u8>,
    error: Option<io::Error>,
}

#[derive(Clone, Default)]
struct RustcStderr(Arc<Mutex<DiagnosticBuffer>>);

impl io::Write for RustcStderr {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut output = self
            .0
            .lock()
            .map_err(|_| io::Error::other("diagnostic output unavailable"))?;
        if output.error.is_none() {
            if bytes.len() > MAX_DIAGNOSTIC_BYTES - output.bytes.len() {
                output.error = Some(io::Error::other(
                    "compiler diagnostics exceed the response budget",
                ));
            } else {
                output.bytes.extend_from_slice(bytes);
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl RustcStderr {
    fn capture_early(&self, redirect: RedirectStderr) -> io::Result<impl Send + use<>> {
        let saved = io::stderr().as_fd().try_clone_to_owned()?;
        let (mut reader, writer) = UnixStream::pair()?;
        let mut output = self.clone();
        let drain =
            std::thread::Builder::new().spawn(move || io::copy(&mut reader, &mut output))?;
        let sink = self.clone();
        let capture = DropGuard::new(writer, move |writer| {
            let restored = redirect(saved.as_fd());
            let closed = writer.shutdown(Shutdown::Write);
            drop(writer);
            let read = drain
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("diagnostic reader failed")));
            if let Err(error) = restored.and(closed).and(read)
                && let Ok(mut output) = sink.0.lock()
            {
                output.error = Some(error);
            }
        });
        redirect(capture.as_fd())?;
        Ok(capture)
    }

    fn capture(&self, opts: &config::Options) -> impl FnOnce(&mut ParseSess) + use<> {
        let writer = Box::new(self.clone());
        let format = opts.error_format;
        let width = opts.diagnostic_width;
        let backtrace = opts.unstable_opts.macro_backtrace;
        let ui_testing = opts.unstable_opts.ui_testing;
        move |psess| {
            let sm = Some(psess.clone_source_map());
            psess.dcx().set_emitter(match format {
                ErrorOutputType::HumanReadable { kind, color_config } => {
                    let dst = Destination::new(writer, color_config.to_color_choice());
                    let theme = if kind.unicode {
                        OutputTheme::Unicode
                    } else {
                        OutputTheme::Ascii
                    };
                    Box::new(
                        AnnotateSnippetEmitter::new(dst)
                            .sm(sm)
                            .short_message(kind.short())
                            .theme(theme)
                            .diagnostic_width(width)
                            .macro_backtrace(backtrace)
                            .ui_testing(ui_testing),
                    )
                }
                ErrorOutputType::Json {
                    pretty,
                    json_rendered,
                    color_config,
                } => Box::new(
                    JsonEmitter::new(writer, sm, pretty, json_rendered, color_config)
                        .diagnostic_width(width)
                        .macro_backtrace(backtrace)
                        .ui_testing(ui_testing),
                ),
            });
        }
    }

    fn into_text(self) -> Result<String, CrabinaryError> {
        let output = Arc::into_inner(self.0)
            .and_then(|buf| buf.into_inner().ok())
            .ok_or_else(|| options::invalid("diagnostics capture failed"))?;
        if let Some(error) = output.error {
            return Err(CrabinaryError::io("capture compiler diagnostics", error));
        }
        String::from_utf8(output.bytes)
            .map_err(|_| options::invalid("non-UTF-8 compiler diagnostics"))
    }
}

#[derive(Clone, Debug)]
struct RecordedRead {
    kind: DepReadKind,
    key: String,
    value_hash: Option<SnapshotHash>,
}

struct CompileFileLoader {
    inner: RealFileLoader,
    reads: Arc<Mutex<Vec<RecordedRead>>>,
}

impl CompileFileLoader {
    fn new(reads: Arc<Mutex<Vec<RecordedRead>>>) -> Self {
        Self {
            inner: RealFileLoader,
            reads,
        }
    }

    fn record(&self, kind: DepReadKind, path: &Path, value_hash: Option<SnapshotHash>) {
        if let Ok(mut guard) = self.reads.lock() {
            guard.push(RecordedRead {
                kind,
                key: path.display().to_string(),
                value_hash,
            });
        }
    }
}

impl FileLoader for CompileFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        let exists = self.inner.file_exists(path);
        if !exists {
            self.record(DepReadKind::AbsentFile, path, None);
        }
        exists
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let res = self.inner.read_file(path);
        match &res {
            Ok(text) => self.record(
                DepReadKind::SourceFile,
                path,
                Some(SnapshotHash::hash_bytes(text.as_bytes())),
            ),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.record(DepReadKind::AbsentFile, path, None);
            }
            Err(_) => {}
        }
        res
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let res = self.inner.read_binary_file(path);
        match &res {
            Ok(bytes) => self.record(
                DepReadKind::IncludedFile,
                path,
                Some(SnapshotHash::hash_bytes(bytes)),
            ),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.record(DepReadKind::AbsentFile, path, None);
            }
            Err(_) => {}
        }
        res
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        self.inner.current_directory()
    }
}

/// Compiles or checks one saved-disk build unit under `rustc 1.100.1`.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] or [`CrabinaryError::Io`] on malformed request
/// inputs or output filesystem failures. Environment inputs also require a resolvable IPC worker.
pub fn compile_unit(req: &CompileUnitRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
    compile_with_stderr(req, None)
}

pub(super) fn compile_with_stderr(
    req: &CompileUnitRequest<'_>,
    redirect_stderr: Option<RedirectStderr>,
) -> Result<AdapterResponse, CrabinaryError> {
    let mut request = *req;
    request.codegen_path = options::resolve(req)?;
    let env = parse_env_pairs(req.env_pairs)?;
    if !env.is_empty() {
        let bin = crabinary_engine::adapter::locate_adapter_bin()?;
        let selectors: Vec<_> = env
            .iter()
            .map(|&(key, value)| DepReadEntry {
                kind: DepReadKind::EnvVar,
                key,
                value_hash: Some(SnapshotHash::hash_bytes(value.as_bytes())),
            })
            .collect();
        let mut worker = observe::spawn_unit(&bin, &env)?;
        request.env_pairs = StrListView::EMPTY;
        let mut compiled = worker.compile_unit(&request)?;
        worker.shutdown()?;
        bind_selectors(&mut compiled.read_log, &selectors)?;
        return Ok(AdapterResponse::Compiled(Box::new(compiled)));
    }
    let _lock = COMPILE_LOCK
        .lock()
        .map_err(|_| options::invalid("previous compiler session failed"))?;
    let dir = Path::new(req.out_dir);
    fs::create_dir_all(dir)
        .map_err(|err| CrabinaryError::io_path("create output directory", dir, err))?;
    let argv = build_rustc_argv(&request);
    loop {
        let reads = Arc::new(Mutex::new(Vec::new()));
        let diags = RustcStderr::default();
        let queries = crate::mir_passes::QuerySession::begin(&request)?;
        let early = redirect_stderr
            .map(|redirect| diags.capture_early(redirect))
            .transpose()
            .map_err(|err| CrabinaryError::io("capture early compiler diagnostics", err))?;
        let outcome = execute_rustc_compile(&request, &argv, &reads, &diags, early);
        let (outputs, i09, mut i10, message) = match outcome {
            Err(CompileFailure::Fallback(reason)) => {
                request.codegen_path = CodegenPath::Reference(reason);
                continue;
            }
            Err(CompileFailure::Output(error)) => return Err(error),
            Ok((outputs, i09, i10)) => (Some(outputs), i09, i10, String::new()),
            Err(CompileFailure::Error(msg)) => {
                (None, I09Summary::default(), I10Summary::default(), msg)
            }
        };
        let stderr = diags.into_text()?;
        let read_log = seal_reads(&reads)?;
        let success = outputs.is_some();
        let (artifacts, svh_repacked) = if let Some(outputs) = outputs {
            outputs.finish(&request, &i09, &mut i10)?
        } else {
            (Vec::new(), false)
        };
        return Ok(AdapterResponse::Compiled(Box::new(CompiledResponse {
            unit_id: request.unit_id,
            success,
            exit_code: i32::from(!success),
            stderr: if stderr.is_empty() { message } else { stderr },
            artifacts,
            read_log,
            i09,
            i10,
            codegen_path: request.codegen_path,
            svh_repacked,
            mir_queries: if success {
                queries.finish()?
            } else {
                crabinary_engine::adapter::MirQueryReport::default()
            },
        })));
    }
}

/// The outer query reads the supplied environment before starting rustc. It can discharge
/// the subprocess's environment barrier only when every effective value agrees with that prefix.
fn bind_selectors(
    log: &mut SealedReadLog,
    selectors: &[DepReadEntry<'_>],
) -> Result<(), CrabinaryError> {
    if !log
        .iter()
        .next()
        .is_some_and(|e| e.kind == DepReadKind::Unordered && e.key == ENV_BARRIER)
    {
        return Ok(());
    }
    if log.iter().skip(1).any(|entry| match entry.kind {
        DepReadKind::EnvVar => !selectors.contains(&entry),
        DepReadKind::AbsentEnvVar | DepReadKind::Unordered => true,
        _ => false,
    }) {
        return Ok(());
    }
    let mut bytes = Vec::with_capacity(log.as_bytes().len());
    for selector in selectors {
        SealedReadLog::append_entry(&mut bytes, selector)?;
    }
    for entry in log.iter().skip(1).filter(|e| e.kind != DepReadKind::EnvVar) {
        SealedReadLog::append_entry(&mut bytes, &entry)?;
    }
    *log = SealedReadLog::seal(bytes)?;
    Ok(())
}

fn parse_env_pairs(env: StrListView<'_>) -> Result<Vec<(&str, &str)>, CrabinaryError> {
    let mut pairs = Vec::with_capacity(env.len() / 2);
    let mut iter = env.iter();
    while let Some(key) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| options::invalid("unpaired environment key"))?;
        if key.is_empty()
            || key.contains(['=', '\0'])
            || value.contains('\0')
            || matches!(
                key,
                "CRABINARY_REPACK_SVH"
                    | "CRABINARY_PROBE_DEBUG_GUARD"
                    | "RUSTC_BOOTSTRAP"
                    | "LD_PRELOAD"
                    | "LD_LIBRARY_PATH"
            )
        {
            return Err(options::invalid(
                "invalid or reserved compiler environment entry",
            ));
        }
        pairs.push((key, value));
    }
    Ok(pairs)
}

fn build_rustc_argv(req: &CompileUnitRequest<'_>) -> Vec<String> {
    let mut argv = vec![
        "rustc".to_owned(),
        req.crate_root.to_owned(),
        "--crate-name".to_owned(),
        req.crate_name.to_owned(),
        "--out-dir".to_owned(),
        req.out_dir.to_owned(),
        "--emit".to_owned(),
        req.emit_kind.to_owned(),
        "--sysroot".to_owned(),
        req.sysroot.unwrap_or(DEFAULT_SYSROOT).to_owned(),
    ];

    for arg in req.rustc_args.iter() {
        argv.push(arg.to_owned());
    }

    let mut dep_dirs = BTreeSet::new();
    let mut ext_iter = req.extern_rlibs.iter();
    while let (Some(ext_name), Some(ext_path)) = (ext_iter.next(), ext_iter.next()) {
        argv.push("--extern".to_owned());
        argv.push(format!("{ext_name}={ext_path}"));
        if let Some(parent) = Path::new(ext_path).parent()
            && !parent.as_os_str().is_empty()
        {
            dep_dirs.insert(parent.display().to_string());
        }
    }
    for dir in dep_dirs {
        argv.push("-L".to_owned());
        argv.push(format!("dependency={dir}"));
    }

    argv
}

enum CompileFailure {
    Fallback(FallbackReason),
    Output(CrabinaryError),
    Error(String),
}

fn execute_rustc_compile(
    req: &CompileUnitRequest<'_>,
    argv: &[String],
    reads: &Arc<Mutex<Vec<RecordedRead>>>,
    diags: &RustcStderr,
    early: Option<impl Send + 'static>,
) -> Result<(Outputs, I09Summary, I10Summary), CompileFailure> {
    let dev = matches!(req.codegen_path, CodegenPath::DevPolicy { .. });
    let override_hook = dev.then_some(override_queries as fn(&Session, &mut Providers));
    observe::begin_unit(req.unit_id);
    let _policy_guard = ActiveMirPolicyGuard::enter(req.codegen_path);

    let res = catch_fatal_errors(|| {
        let mut early_dcx = EarlyDiagCtxt::new(config::ErrorOutputType::default());
        let args_slice = &argv[1..];
        let matches = match rustc_driver::handle_options(&early_dcx, args_slice) {
            rustc_driver::HandledOptions::Normal(m) => m,
            rustc_driver::HandledOptions::HelpOnly(_) | rustc_driver::HandledOptions::None => {
                return Err(CompileFailure::Error(
                    "rustc options triggered early exit".to_owned(),
                ));
            }
        };

        let mut opts = config::build_session_options(&mut early_dcx, &matches);
        if let CodegenPath::DevPolicy { passes, .. } = req.codegen_path {
            apply_dev_policy_session_pins(&mut opts, passes);
        }

        let capture = diags.capture(&opts);
        let config = interface::Config {
            opts,
            crate_cfg: matches.opt_strs("cfg"),
            crate_check_cfg: matches.opt_strs("check-cfg"),
            input: Input::File(PathBuf::from(req.crate_root)),
            output_file: None,
            output_dir: Some(PathBuf::from(req.out_dir)),
            ice_file: None,
            file_loader: Some(Box::new(CompileFileLoader::new(Arc::clone(reads)))),
            lint_caps: HashMap::default(),
            psess_created: Some(Box::new(move |psess| {
                drop(early);
                capture(psess);
            })),
            track_state: None,
            register_lints: None,
            override_queries: override_hook,
            extra_symbols: Vec::new(),
            make_codegen_backend: None,
            using_internal_features: &rustc_driver::USING_INTERNAL_FEATURES,
        };

        let observed = observe::config(&config, req.codegen_path);
        interface::run_compiler(config, |compiler| {
            compile_session(compiler, req, reads, observed)
        })
    });
    res.unwrap_or_else(|_| {
        Err(CompileFailure::Error(
            "rustc fatal compilation error".to_owned(),
        ))
    })
}

fn compile_session(
    compiler: &interface::Compiler,
    req: &CompileUnitRequest<'_>,
    reads: &Arc<Mutex<Vec<RecordedRead>>>,
    observed: Option<observe::ConfigRecord>,
) -> Result<(Outputs, I09Summary, I10Summary), CompileFailure> {
    let dev = matches!(req.codegen_path, CodegenPath::DevPolicy { .. });
    if dev && options::may_expand_proc_macros(compiler) {
        return Err(CompileFailure::Fallback(
            FallbackReason::ExternalGeneratorUnverified,
        ));
    }
    let sess = &compiler.sess;
    let codegen_backend = &*compiler.codegen_backend;
    let krate = passes::parse(sess);

    let (tcx_out, incr_comp) = create_and_enter_global_ctxt(compiler, krate, |tcx| {
        let _ = tcx.resolver_for_lowering();
        if dev && !options::dependency_paths_verified(tcx, req) {
            return Err(CompileFailure::Fallback(FallbackReason::UnclassifiedFlag));
        }
        tcx.ensure_ok().analysis(());
        let has_errs = tcx.dcx().has_errors().is_some();
        let macro_dependency = tcx
            .crates(())
            .iter()
            .any(|&id| tcx.crate_dep_kind(id).macros_only());
        if dev && macro_dependency {
            tcx.dcx()
                .fatal("macro dependencies changed during analysis; refusing to replay expansion");
        }
        if dev && !has_errs && options::external_abi(tcx) {
            return Err(CompileFailure::Fallback(
                FallbackReason::ExternalAbiBoundary,
            ));
        }
        #[cfg(test)]
        crate::mir_passes::LAST_OBSERVED_MIR_OPT_LEVEL.store(
            tcx.sess.mir_opt_level(),
            std::sync::atomic::Ordering::SeqCst,
        );
        if let Some(record) = observed {
            let digest = reads
                .lock()
                .map_err(|_| CompileFailure::Error("lost source read log".into()))?
                .iter()
                .find(|read| read.kind == DepReadKind::SourceFile && read.key == record.input)
                .and_then(|read| read.value_hash)
                .ok_or_else(|| CompileFailure::Error("missing compiler input digest".into()))?;
            record.session(tcx, compiler, digest);
        }
        let outputs = Outputs::from_compiler(req, tcx).map_err(CompileFailure::Output)?;
        passes::write_dep_info(tcx);
        collect_session_dep_reads(tcx, reads, macro_dependency);
        if has_errs {
            return Ok((outputs, I09Summary::default(), I10Summary::default(), None));
        }
        emit_requested_mir(tcx)?;
        let include_mono = !req.check_only && sess.opts.output_types.should_codegen();
        let i10 = compute_i10_summary(tcx, include_mono);
        let linker = Linker::codegen_and_build_linker(tcx, codegen_backend);
        let i09 = compute_i09_summary(tcx);
        Ok((outputs, i09, i10, Some(linker)))
    });

    let (mut outputs, i09, i10, linker_opt) = tcx_out?;
    if let Some(linker) = linker_opt {
        outputs
            .link(linker, compiler, incr_comp)
            .map_err(CompileFailure::Output)?;
    }
    if sess.dcx().has_errors().is_some() {
        return Err(CompileFailure::Error(String::new()));
    }
    Ok((outputs, i09, i10))
}

fn emit_requested_mir(tcx: rustc_middle::ty::TyCtxt<'_>) -> Result<(), CompileFailure> {
    let output_types = &tcx.sess.opts.output_types;
    if output_types.contains_key(&config::OutputType::Mir) {
        rustc_driver::pretty::emit_mir(tcx)
            .map_err(|e| CompileFailure::Output(CrabinaryError::io("emit MIR", e)))?;
    }
    Ok(())
}

fn dep_file(log: &mut Vec<RecordedRead>, kind: DepReadKind, path: &Path) {
    let mut hash = blake3::Hasher::new();
    let digest = fs::File::open(path)
        .and_then(|file| {
            hash.update_reader(file)
                .map(|h| SnapshotHash::from_bytes(*h.finalize().as_bytes()))
        })
        .ok();
    log.push(RecordedRead {
        kind,
        key: path.display().to_string(),
        value_hash: digest,
    });
}

fn collect_session_dep_reads(
    tcx: rustc_middle::ty::TyCtxt<'_>,
    reads: &Arc<Mutex<Vec<RecordedRead>>>,
    macro_dependency: bool,
) {
    let Ok(mut guard) = reads.lock() else {
        return;
    };
    let sess: &Session = tcx.sess;

    let untracked_file = sess.file_depinfo.borrow().iter().any(|path| {
        !guard
            .iter()
            .any(|e| e.kind == DepReadKind::IncludedFile && e.key == path.as_str())
    });
    if macro_dependency || untracked_file || !sess.env_depinfo.borrow().is_empty() {
        guard.insert(
            0,
            RecordedRead {
                kind: DepReadKind::Unordered,
                key: if macro_dependency || untracked_file {
                    "rustc-session"
                } else {
                    ENV_BARRIER
                }
                .to_owned(),
                value_hash: None,
            },
        );
    }

    for &(key, val_opt) in sess.env_depinfo.borrow().iter() {
        match val_opt {
            Some(v) => guard.push(RecordedRead {
                kind: DepReadKind::EnvVar,
                key: key.as_str().to_owned(),
                value_hash: Some(SnapshotHash::hash_bytes(v.as_str().as_bytes())),
            }),
            None => guard.push(RecordedRead {
                kind: DepReadKind::AbsentEnvVar,
                key: key.as_str().to_owned(),
                value_hash: None,
            }),
        }
    }

    for path_sym in sess.file_depinfo.borrow().iter() {
        if guard
            .iter()
            .any(|e| e.kind == DepReadKind::IncludedFile && e.key == path_sym.as_str())
        {
            continue;
        }
        let p = Path::new(path_sym.as_str());
        dep_file(&mut guard, DepReadKind::IncludedFile, p);
    }

    for &cnum in tcx.crates(()) {
        let src = tcx.used_crate_source(cnum);
        for path in [&src.rmeta, &src.rlib, &src.dylib].into_iter().flatten() {
            dep_file(&mut guard, DepReadKind::UpstreamExtern, path);
        }
    }

    for sf in sess.source_map().files().iter() {
        if let FileName::Real(real) = &sf.name
            && let Some(local) = real.local_path()
            && !local.as_os_str().is_empty()
        {
            let pos_key = format!("{}:len={}", local.display(), sf.normalized_source_len.0);
            guard.push(RecordedRead {
                kind: DepReadKind::SourcePosition,
                key: pos_key,
                value_hash: Some(SnapshotHash::hash_bytes(
                    &sf.normalized_source_len.0.to_le_bytes(),
                )),
            });
        }
    }
}

fn seal_reads(reads: &Arc<Mutex<Vec<RecordedRead>>>) -> Result<SealedReadLog, CrabinaryError> {
    let guard = reads
        .lock()
        .map_err(|_| options::invalid("compiler dependency log unavailable"))?;
    let mut buf = Vec::new();
    for entry in guard.iter() {
        if entry.value_hash.is_none()
            && !matches!(
                entry.kind,
                DepReadKind::AbsentFile | DepReadKind::AbsentEnvVar | DepReadKind::Unordered
            )
        {
            return Err(options::invalid(
                "compiler dependency changed while recording inputs",
            ));
        }
        SealedReadLog::append_entry(
            &mut buf,
            &DepReadEntry {
                kind: entry.kind,
                key: &entry.key,
                value_hash: entry.value_hash,
            },
        )?;
    }
    SealedReadLog::seal(buf)
}

#[cfg(test)]
mod tests {
    use crabinary_engine::adapter::{
        CodegenPath, CompileUnitRequest, CompiledResponse, DepReadKind, DevPolicyVersion, PassMask,
    };

    use super::*;
    use crate::svh::{read_rlib_svh, read_rmeta_svh};
    use crate::tests::{
        TEST_COMPILER_LOCK, TempTestDir, config_id, saved_disk, str_list_view, unit_id,
    };

    #[test]
    fn compiler_environment_cannot_inject_a_hash_or_process_controls() {
        let mut buf = Vec::new();
        for input in [
            &["KEY"][..],
            &["BAD=KEY", "x"],
            &["LD_PRELOAD", "x"],
            &["CRABINARY_REPACK_SVH", "00112233445566778899aabbccddeeff"],
            &["CRABINARY_REPACK_SVH", "deadbeef"],
        ] {
            assert!(parse_env_pairs(str_list_view(input, &mut buf)).is_err());
        }
        assert_eq!(
            parse_env_pairs(str_list_view(&["CUSTOM_VAR", "val"], &mut buf)).unwrap(),
            [("CUSTOM_VAR", "val")]
        );
    }

    #[test]
    fn public_dispatch_compiles_env_inputs_in_the_adapter_not_the_caller() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        use std::process::{Command, Stdio};

        if let Some(out) = std::env::var_os("CRABINARY_DISPATCH_TEST_OUT") {
            let out = PathBuf::from(out);
            let mut args = Vec::new();
            let mut env = Vec::new();
            let input = out.join("main.rs");
            let req = CompileUnitRequest {
                unit_id: unit_id(1),
                config_id: config_id(1),
                snapshot: saved_disk(1),
                crate_name: "env_probe",
                crate_root: input.to_str().unwrap(),
                out_dir: out.to_str().unwrap(),
                emit_kind: "link",
                sysroot: None,
                codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
                rustc_args: str_list_view(&["--edition=2024", "--crate-type=bin"], &mut args),
                extern_rlibs: StrListView::EMPTY,
                env_pairs: str_list_view(&["CUSTOM_VAR", "yes"], &mut env),
                repack_svh: None,
                dev_queries: None,
                check_only: false,
            };
            let response = crate::dispatch_request(
                &crabinary_engine::adapter::AdapterRequest::CompileUnit(req),
            )
            .unwrap();
            let AdapterResponse::Compiled(built) = response else {
                panic!("expected compiler response")
            };
            assert!(built.success, "{}", built.stderr);
            assert_eq!(
                built.read_log.iter().next(),
                Some(DepReadEntry {
                    kind: DepReadKind::EnvVar,
                    key: "CUSTOM_VAR",
                    value_hash: Some(SnapshotHash::hash_bytes(b"yes")),
                })
            );
            assert_eq!(std::env::var("CUSTOM_VAR").unwrap(), "parent");
            return;
        }

        let tmp = TempTestDir::new("public-dispatch");
        tmp.write(
            "main.rs",
            r#"fn main() { print!("{}", env!("CUSTOM_VAR")); }"#,
        );
        let bin = if std::env::var_os("CRABINARY_ADAPTER_BIN").is_some() {
            crabinary_engine::adapter::locate_adapter_bin().unwrap()
        } else {
            let output = Command::new("python3")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/test_binary.py"))
                .arg(env!("CARGO"))
                .stderr(Stdio::inherit())
                .output()
                .unwrap();
            assert!(output.status.success(), "adapter build: {}", output.status);
            PathBuf::from(OsString::from_vec(output.stdout))
        };
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env("CRABINARY_DISPATCH_TEST_OUT", tmp.path())
            .env("CRABINARY_ADAPTER_BIN", bin)
            .env("CUSTOM_VAR", "parent")
            .status()
            .unwrap();
        assert!(status.success());
        let run = Command::new(tmp.path().join("env_probe")).output().unwrap();
        assert!(run.status.success());
        assert_eq!(run.stdout, b"yes");
    }

    struct CompileCase<'a> {
        id: u8,
        name: &'a str,
        src: &'a Path,
        out_dir: &'a Path,
        crate_type: &'a str,
        emit_kind: &'a str,
        externs: &'a [&'a str],
        env: &'a [&'a str],
        repack_svh: Option<crabinary_engine::adapter::RepackEvidence<'a>>,
    }

    fn run_compile(case: &CompileCase<'_>) -> CompiledResponse {
        let mut args_buf = Vec::new();
        let crate_type_arg = format!("--crate-type={}", case.crate_type);
        let args = str_list_view(
            &["--edition=2024", &crate_type_arg, "-Cdebuginfo=2"],
            &mut args_buf,
        );
        let mut ext_buf = Vec::new();
        let ext_view = str_list_view(case.externs, &mut ext_buf);
        let mut env_buf = Vec::new();
        let env_view = str_list_view(case.env, &mut env_buf);
        let resp = compile_unit(&CompileUnitRequest {
            unit_id: unit_id(case.id),
            config_id: config_id(1),
            snapshot: saved_disk(case.id),
            crate_name: case.name,
            crate_root: &case.src.display().to_string(),
            out_dir: &case.out_dir.display().to_string(),
            emit_kind: case.emit_kind,
            sysroot: None,
            codegen_path: CodegenPath::DevPolicy {
                version: DevPolicyVersion(1),
                passes: PassMask::ALL,
            },
            rustc_args: args,
            extern_rlibs: ext_view,
            env_pairs: env_view,
            repack_svh: case.repack_svh,
            dev_queries: None,
            check_only: false,
        })
        .unwrap();
        let AdapterResponse::Compiled(c) = resp else {
            panic!("expected Compiled")
        };
        assert!(c.success, "{} stderr: {}", case.name, c.stderr);
        *c
    }

    #[test]
    fn repack_svh_preserves_downstream_rlib_linking_across_private_body_edit() {
        let _guard = TEST_COMPILER_LOCK.lock().unwrap();
        let tmp = TempTestDir::new("compile-repack");
        let dep_out = tmp.path().join("dep_out");
        let mid_out = tmp.path().join("mid_out");
        let app_out = tmp.path().join("app_out");

        let dep_src = tmp.write(
            "dep/src/lib.rs",
            "#[inline(never)]\npub fn compute(x: u32) -> u32 { x.wrapping_add(1) }\n",
        );
        let mid_src = tmp.write(
            "mid/src/lib.rs",
            "pub fn via_mid(x: u32) -> u32 { dep_crate::compute(x) }\n",
        );
        let app_src = tmp.write(
            "app/src/main.rs",
            "fn main() { assert_eq!(mid_crate::via_mid(40), 42); }\n",
        );

        let rlib_path = dep_out.join("libdep_crate.rlib");
        let rmeta_path = dep_out.join("libdep_crate.rmeta");
        let mid_rlib = mid_out.join("libmid_crate.rlib");

        let first = run_compile(&CompileCase {
            id: 1,
            name: "dep_crate",
            src: &dep_src,
            out_dir: &dep_out,
            crate_type: "rlib",
            emit_kind: "link,metadata",
            externs: &[],
            env: &[],
            repack_svh: None,
        });
        let svh_v1 = read_rmeta_svh(&rmeta_path).unwrap();
        assert_eq!(svh_v1, read_rlib_svh(&rlib_path).unwrap());

        let rlib_str = rlib_path.display().to_string();
        let _ = run_compile(&CompileCase {
            id: 2,
            name: "mid_crate",
            src: &mid_src,
            out_dir: &mid_out,
            crate_type: "rlib",
            emit_kind: "link,metadata",
            externs: &["dep_crate", &rlib_str],
            env: &[],
            repack_svh: None,
        });

        fs::write(
            &dep_src,
            "#[inline(never)]\npub fn compute(x: u32) -> u32 { x.wrapping_add(2) }\n",
        )
        .unwrap();
        let c2 = run_compile(&CompileCase {
            id: 1,
            name: "dep_crate",
            src: &dep_src,
            out_dir: &dep_out,
            crate_type: "rlib",
            emit_kind: "link,metadata",
            externs: &[],
            env: &[],
            repack_svh: first.repack_evidence(config_id(1), dep_out.to_str().unwrap()),
        });
        assert!(
            c2.svh_repacked,
            "prior={:?} current={:?}",
            first.i10, c2.i10
        );
        assert_eq!(read_rmeta_svh(&rmeta_path).unwrap(), svh_v1);
        assert_eq!(read_rlib_svh(&rlib_path).unwrap(), svh_v1);
        assert!(
            c2.read_log
                .iter()
                .any(|e| matches!(e.kind, DepReadKind::SourceFile) && e.key.ends_with("lib.rs"))
        );

        let mid_str = mid_rlib.display().to_string();
        let app = run_compile(&CompileCase {
            id: 4,
            name: "app_crate",
            src: &app_src,
            out_dir: &app_out,
            crate_type: "bin",
            emit_kind: "link",
            externs: &["mid_crate", &mid_str, "dep_crate", &rlib_str],
            env: &[],
            repack_svh: None,
        });
        assert!(
            app.read_log
                .iter()
                .any(|e| matches!(e.kind, DepReadKind::UpstreamExtern)
                    && e.key.contains("dep_crate"))
        );
        let run = std::process::Command::new(app_out.join("app_crate"))
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "stale mid_crate linked with repacked dep_crate v2"
        );
    }

    #[test]
    fn generic_edit_must_change_svh_and_invalidate_exported_mir() {
        let _guard = TEST_COMPILER_LOCK.lock().unwrap();
        let tmp = TempTestDir::new("compile-generic-edit");
        let src = tmp.write(
            "src/lib.rs",
            "#[inline]\npub fn answer<T>(_: T) -> u32 { 1 }\n",
        );
        let out_dir = tmp.path().join("out_dir");
        fs::create_dir_all(&out_dir).unwrap();
        let case = CompileCase {
            id: 20,
            name: "generic_demo",
            src: &src,
            out_dir: &out_dir,
            crate_type: "rlib",
            emit_kind: "link,metadata",
            externs: &[],
            env: &[],
            repack_svh: None,
        };
        let first = run_compile(&case);
        let rmeta_path = out_dir.join("libgeneric_demo.rmeta");
        let first_svh = read_rmeta_svh(&rmeta_path).unwrap();
        assert_eq!(first_svh.len(), 16);
        fs::write(&src, "#[inline]\npub fn answer<T>(_: T) -> u32 { 2 }\n").unwrap();
        let second = run_compile(&CompileCase {
            repack_svh: first.repack_evidence(config_id(1), out_dir.to_str().unwrap()),
            ..case
        });
        assert!(!second.svh_repacked);
        assert_ne!(
            first.i09.generic_bodies_hash,
            second.i09.generic_bodies_hash
        );
        assert_ne!(first_svh, read_rmeta_svh(&rmeta_path).unwrap());
    }
}
