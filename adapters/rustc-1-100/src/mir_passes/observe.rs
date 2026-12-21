use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use crabinary_engine::adapter::{CodegenPath, PassMask, SnapshotHash, UnitId};
use crabinary_engine::codegen_policy::AdapterClient;
use crabinary_engine::error::CrabinaryError;
use rustc_hir::def_id::LocalDefId;
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::mir::Body;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{Input, Lto, Options};
use rustix::fs::OFlags;

use crate::options::invalid;

static SINK: OnceLock<File> = OnceLock::new();
static UNIT: Mutex<String> = Mutex::new(String::new());

pub(crate) fn init() -> Result<(), CrabinaryError> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--ipc-unit")) {
        return Ok(());
    }
    let Some(fd) = args.next() else {
        return Ok(());
    };
    let fd = fd
        .to_str()
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|&n| n > 2)
        .ok_or_else(|| invalid("invalid observation descriptor"))?;
    let file = open_descriptor(fd)
        .map_err(|err| CrabinaryError::io("bind observation descriptor", err))?;
    SINK.set(file)
        .map_err(|_| invalid("observation channel already bound"))
}

pub(super) fn open_descriptor(fd: i32) -> io::Result<File> {
    let file = File::options()
        .append(true)
        .custom_flags((OFlags::NONBLOCK | OFlags::NOCTTY).bits().cast_signed())
        .open(format!("/proc/self/fd/{fd}"))?;
    let sink = file.metadata()?;
    if !sink.is_file() {
        return Err(io::Error::other("observation requires a regular file"));
    }
    for stream in ["/proc/self/fd/0", "/proc/self/fd/1", "/proc/self/fd/2"] {
        let stdio = std::fs::metadata(stream)?;
        if (sink.dev(), sink.ino()) == (stdio.dev(), stdio.ino()) {
            return Err(io::Error::other("observation aliases standard I/O"));
        }
    }
    Ok(file)
}

pub(crate) fn spawn_unit(
    bin: &Path,
    env: &[(&str, &str)],
) -> Result<AdapterClient, CrabinaryError> {
    let mut command = Command::new(bin);
    command.arg("--ipc-unit").envs(env.iter().copied());
    if let Some(file) = SINK.get() {
        command.arg(file.as_raw_fd().to_string());
        // SAFETY: The static file stays open. Only the child calls the async-signal-safe fcntl.
        unsafe {
            command.pre_exec(move || {
                rustix::io::fcntl_setfd(file, rustix::io::FdFlags::empty()).map_err(Into::into)
            });
        }
    }
    AdapterClient::spawn_command(bin, &mut command)
}

pub(crate) fn begin_unit(unit: UnitId) {
    if SINK.get().is_some()
        && let Ok(mut current) = UNIT.lock()
    {
        *current = unit.0.to_string();
    }
}

pub(super) fn entry(tcx: TyCtxt<'_>, body: &Body<'_>, letter: &str) {
    if SINK.get().is_none() {
        return;
    }
    let unit = current_unit();
    let def = tcx.def_path_str(body.source.def_id());
    let mask = super::ACTIVE_PASS_MASK.load(Ordering::SeqCst);
    emit(tcx, &format!("entry\t{unit}\t{letter}\t{def}\t{mask}\n"));
}

pub(super) struct PassEvent {
    pub(super) letter: &'static str,
    pub(super) mask: PassMask,
    pub(super) changed: bool,
}

pub(super) fn pass(tcx: TyCtxt<'_>, did: LocalDefId, event: &PassEvent) {
    if SINK.get().is_none() {
        return;
    }
    let unit = current_unit();
    let line = format!(
        "pass\t{unit}\t{}\t{}\t{}\t{}\n",
        event.letter,
        tcx.def_path_str(did),
        event.mask.bits(),
        u8::from(event.changed)
    );
    emit(tcx, &line);
}

pub(crate) struct ConfigRecord {
    pub(crate) input: String,
    identity: String,
    settings: String,
}

pub(crate) fn config(config: &Config, codegen_path: CodegenPath) -> Option<ConfigRecord> {
    SINK.get()?;
    let Input::File(path) = &config.input else {
        return None;
    };
    let opts = &config.opts;
    let hook = if config.override_queries.is_some() {
        "installed"
    } else {
        "absent"
    };
    let settings = format!(
        "{}\toverride={hook}\ttarget-cpu={}\ttarget-features={}\tmir-opt-level={:?}\tlto={:?}\tcodegen-units={:?}\toverflow-checks={:?}\tpanic={:?}",
        common(opts),
        opts.cg.target_cpu.as_deref().unwrap_or("default"),
        opts.cg.target_feature,
        opts.unstable_opts.mir_opt_level,
        opts.cg.lto,
        opts.cg.codegen_units,
        opts.cg.overflow_checks,
        opts.cg.panic,
    );
    Some(ConfigRecord {
        input: path.display().to_string(),
        identity: format!("{}\t{}", current_unit(), route(codegen_path)),
        settings,
    })
}

impl ConfigRecord {
    pub(crate) fn session(&self, tcx: TyCtxt<'_>, compiler: &Compiler, digest: SnapshotHash) {
        let sess = tcx.sess;
        let mut features: Vec<_> = sess
            .internal_target_features
            .iter()
            .map(rustc_span::Symbol::as_str)
            .collect();
        features.sort_unstable();
        let identity = &self.identity;
        emit(
            tcx,
            &format!(
                "config\t{identity}\tinput-digest={digest}\t{}\n",
                self.settings
            ),
        );
        let line = format!(
            "session\t{identity}\tinput-digest={digest}\t{}\ttarget-cpu={}\ttarget-features={}\tmir-opt-level={}\tlto={}\tcodegen-units={}\toverflow-checks={}\tpanic={}\n",
            common(&sess.opts),
            compiler.codegen_backend.target_cpu(sess),
            features.join(","),
            sess.mir_opt_level(),
            lto_name(&sess.lto()),
            sess.codegen_units().as_usize(),
            sess.overflow_checks(),
            sess.panic_strategy().desc(),
        );
        emit(tcx, &line);
    }
}

fn common(opts: &Options) -> String {
    format!(
        "target={}\topt-level={:?}\tllvm-passes={}\tllvm-args={}\tno-prepopulate-passes={}\tdebuginfo={:?}\tdebug-assertions={}\tcross-crate-inline-threshold={:?}",
        opts.target_triple.tuple(),
        opts.optimize,
        list(&opts.cg.passes),
        list(&opts.cg.llvm_args),
        opts.cg.no_prepopulate_passes,
        opts.debuginfo,
        opts.debug_assertions,
        opts.unstable_opts.cross_crate_inline_threshold,
    )
}

fn current_unit() -> String {
    UNIT.lock().map_or_default(|unit| unit.clone())
}

fn route(codegen_path: CodegenPath) -> String {
    match codegen_path {
        CodegenPath::DevPolicy { version, passes } => {
            format!("dev-policy/v{}/mask={}", version.0, passes.bits())
        }
        CodegenPath::Reference(reason) => format!("reference/{reason}"),
    }
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(",")
    }
}

fn lto_name(lto: &Lto) -> &'static str {
    match lto {
        Lto::No => "no",
        Lto::Thin => "thin",
        Lto::ThinLocal => "thin-local",
        Lto::Fat => "fat",
    }
}

fn emit(tcx: TyCtxt<'_>, line: &str) {
    if let Err(err) = append(line) {
        tcx.dcx()
            .fatal(format!("observation channel write failed: {err}"));
    }
}

fn append(line: &str) -> io::Result<()> {
    let Some(mut file) = SINK.get() else {
        return Ok(());
    };
    if file.write(line.as_bytes())? == line.len() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short observation write",
        ))
    }
}
