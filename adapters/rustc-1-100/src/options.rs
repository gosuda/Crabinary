//! Reconcile the planner's route with the actual version-specific compiler arguments.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::path::Path;

use crabinary_engine::adapter::{
    CodegenPath, CompileUnitRequest, DevPolicyVersion, FallbackReason,
};
use crabinary_engine::codegen_policy::SUPPORTED_DEV_POLICY_TARGET;
use crabinary_engine::error::CrabinaryError;
use rustc_abi::ExternAbi;
use rustc_hir::def::DefKind;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Expr, ExprKind};
use rustc_middle::ty::{self, TyCtxt};

pub(crate) fn invalid(detail: &str) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "compiler arguments",
        detail: detail.to_owned(),
    }
}

fn forbidden_compile_arg(key: &str) -> bool {
    key.starts_with("-o")
        || !key.starts_with('-')
        || matches!(
            key,
            "--out-dir"
                | "--emit"
                | "--print"
                | "--sysroot"
                | "--crate-name"
                | "--extern"
                | "--help"
                | "-h"
                | "--version"
                | "-V"
                | "-vV"
                | "--explain"
                | "--"
        )
}

pub(crate) fn resolve(req: &CompileUnitRequest<'_>) -> Result<CodegenPath, CrabinaryError> {
    if req.crate_name.is_empty() || req.out_dir.is_empty() || !Path::new(req.crate_root).is_file() {
        return Err(invalid("missing crate name, source or output directory"));
    }
    if !req.extern_rlibs.len().is_multiple_of(2) || !req.env_pairs.len().is_multiple_of(2) {
        return Err(invalid(
            "environment and extern lists must contain key/value pairs",
        ));
    }
    if req.emit_kind.split(',').any(|kind| {
        !matches!(kind, "metadata" | "dep-info")
            && (req.check_only
                || !matches!(kind, "link" | "obj" | "mir" | "asm" | "llvm-bc" | "llvm-ir"))
    }) {
        return Err(invalid(
            "invalid output kind or native output requested for check",
        ));
    }
    if matches!(req.codegen_path, CodegenPath::DevPolicy { version, .. } if version != DevPolicyVersion::V1)
    {
        return Err(invalid("unsupported development policy version"));
    }
    let mut fallback = None;
    let mut args = req.rustc_args.iter();
    while let Some(arg) = args.next() {
        let (key, value) = if matches!(
            arg,
            "-C" | "--codegen"
                | "-Z"
                | "--crate-type"
                | "--target"
                | "--edition"
                | "--cfg"
                | "--check-cfg"
                | "--cap-lints"
                | "--remap-path-prefix"
                | "-L"
                | "-l"
                | "-A"
                | "-W"
                | "-D"
                | "-F"
                | "--allow"
                | "--warn"
                | "--deny"
                | "--forbid"
                | "--error-format"
                | "--json"
                | "--color"
        ) {
            (
                arg,
                args.next()
                    .ok_or_else(|| invalid("missing compiler option value"))?,
            )
        } else if let Some(codegen) = arg.strip_prefix("-C") {
            ("-C", codegen)
        } else {
            arg.split_once('=').unwrap_or((arg, ""))
        };
        if forbidden_compile_arg(key) {
            return Err(invalid(
                "input, outputs and externs must use typed fields; command modes are not compile requests",
            ));
        }
        if key == "-Ldependency" && !req.extern_rlibs.is_empty() && Path::new(value).is_absolute() {
            continue;
        }
        if let Some(reason) = exclusion(key, value) {
            fallback.get_or_insert(reason);
        }
    }
    if req.crate_name == "build_script_build"
        || Path::new(req.crate_root)
            .file_name()
            .is_some_and(|name| name == "build.rs")
    {
        fallback = Some(FallbackReason::HostBuildScript);
    }
    if req.sysroot.is_some_and(|s| s != crate::DEFAULT_SYSROOT) {
        fallback = Some(FallbackReason::CompatibilityExclusion);
    }
    Ok(match (req.codegen_path, fallback) {
        (CodegenPath::DevPolicy { .. }, Some(reason)) => CodegenPath::Reference(reason),
        _ => req.codegen_path,
    })
}

pub(crate) fn dependency_paths_verified(tcx: TyCtxt<'_>, req: &CompileUnitRequest<'_>) -> bool {
    let mut dirs: BTreeSet<_> = req
        .rustc_args
        .iter()
        .filter_map(|arg| arg.strip_prefix("-Ldependency="))
        .map(Path::new)
        .collect();
    if dirs.is_empty() {
        return true;
    }
    for path in req.extern_rlibs.iter().skip(1).step_by(2) {
        if let Some(dir) = Path::new(path).parent() {
            dirs.remove(dir);
        }
    }
    if dirs.is_empty() {
        return true;
    }
    for &id in tcx.crates(()) {
        let source = tcx.used_crate_source(id);
        for path in [&source.rmeta, &source.rlib].into_iter().flatten() {
            if let Some(dir) = path.parent()
                && !dir.starts_with(crate::DEFAULT_SYSROOT)
            {
                dirs.remove(dir);
            }
        }
    }
    dirs.is_empty()
}

fn exclusion(key: &str, value: &str) -> Option<FallbackReason> {
    use FallbackReason as Reason;
    match key {
        "--crate-type" if value == "proc-macro" => Some(Reason::HostProcMacro),
        "--crate-type" if !matches!(value, "lib" | "rlib" | "bin") => {
            Some(Reason::ExternalAbiBoundary)
        }
        "--target" if value != SUPPORTED_DEV_POLICY_TARGET => Some(Reason::UnsupportedTarget),
        "--error-format" if value == "json" => None,
        "--target"
        | "--crate-type"
        | "--edition"
        | "--cfg"
        | "--check-cfg"
        | "--cap-lints"
        | "--remap-path-prefix"
        | "--test"
        | "-g"
        | "-A"
        | "-W"
        | "-D"
        | "-F"
        | "--allow"
        | "--warn"
        | "--deny"
        | "--forbid" => None,
        "-O" => Some(Reason::UserOptLevelOverride),
        "-C" | "--codegen" => codegen_exclusion(value),
        "-Z" if value.contains("sanitizer") => Some(Reason::InstrumentationEnabled),
        arg if arg.starts_with("-Zsanitizer") => Some(Reason::InstrumentationEnabled),
        arg if ["-A", "-W", "-D", "-F"]
            .iter()
            .any(|prefix| arg.starts_with(prefix)) =>
        {
            None
        }
        _ => Some(Reason::UnclassifiedFlag),
    }
}

fn codegen_exclusion(value: &str) -> Option<FallbackReason> {
    use FallbackReason as Reason;
    let (name, value) = value.split_once('=').unwrap_or((value, ""));
    match name {
        "opt-level" | "opt_level" => Some(Reason::UserOptLevelOverride),
        "lto" | "linker-plugin-lto" | "linker_plugin_lto" => Some(Reason::ExplicitLto),
        "instrument-coverage" | "instrument_coverage" | "profile-generate" | "profile-use" => {
            Some(Reason::InstrumentationEnabled)
        }
        "debug-assertions" | "overflow-checks" if !matches!(value, "on" | "yes" | "true" | "y") => {
            Some(Reason::CompatibilityExclusion)
        }
        "debug-assertions"
        | "overflow-checks"
        | "debuginfo"
        | "metadata"
        | "extra-filename"
        | "codegen-units"
        | "embed-bitcode"
        | "panic"
        | "split-debuginfo"
        | "strip"
        | "force-frame-pointers" => None,
        _ => Some(Reason::UnclassifiedFlag),
    }
}

/// Rustc 1.100 records the complete transitive crate list, including `MacrosOnly`,
/// in each extern's metadata root. Inspect it before expansion without loading a dylib.
pub(crate) fn may_expand_proc_macros(compiler: &rustc_interface::interface::Compiler) -> bool {
    let sess = &compiler.sess;
    let mut externs = sess.opts.externs.iter().peekable();
    if externs.peek().is_none() {
        return false;
    }
    let loader = compiler.codegen_backend.metadata_loader();
    let kinds = ["root".to_owned()];
    let mut listing = Vec::new();
    externs.any(|(_, entry)| {
        let Some(mut files) = entry.files() else {
            return true;
        };
        files.any(|file| {
            listing.clear();
            let path = file.original();
            if path.file_name().is_none()
                || rustc_metadata::locator::list_file_metadata(
                    &sess.target,
                    path,
                    &*loader,
                    &mut listing,
                    &kinds,
                    sess.cfg_version,
                )
                .is_err()
            {
                return true;
            }
            let Ok(root) = std::str::from_utf8(&listing) else {
                return true;
            };
            !root.lines().any(|line| line == "proc_macro false")
                || root.lines().any(|line| line.contains(" kind MacrosOnly "))
        })
    })
}

pub(crate) fn external_abi(tcx: TyCtxt<'_>) -> bool {
    use rustc_structures::CrateType;
    if tcx
        .crate_types()
        .iter()
        .any(|ty| !matches!(ty, CrateType::Executable | CrateType::Rlib))
    {
        return true;
    }
    tcx.hir_crate_items(())
        .definitions()
        .any(|id| match tcx.def_kind(id) {
            DefKind::ForeignMod => true,
            DefKind::Fn | DefKind::AssocFn => {
                tcx.codegen_fn_attrs(id).contains_extern_indicator()
                    || tcx.fn_sig(id).instantiate_identity().skip_norm_wip().abi()
                        != ExternAbi::Rust
            }
            _ => false,
        })
        || tcx.hir_body_owners().any(|id| {
            if tcx.def_kind(id) == DefKind::AnonConst
                && tcx.anon_const_kind(id) != ty::AnonConstKind::NonTypeSystemInline
            {
                return false;
            }
            ExternalCalls {
                tcx,
                types: tcx.typeck(id),
            }
            .visit_body(tcx.hir_body_owned_by(id))
            .is_break()
        })
}

struct ExternalCalls<'tcx> {
    tcx: TyCtxt<'tcx>,
    types: &'tcx ty::TypeckResults<'tcx>,
}

impl<'tcx> Visitor<'tcx> for ExternalCalls<'tcx> {
    type Result = ControlFlow<()>;

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) -> Self::Result {
        let signature_abi = |id| self.tcx.fn_sig(id).skip_binder().skip_binder().abi();
        let abi = match expr.kind {
            ExprKind::Call(callee, _) => match *self.types.expr_ty_adjusted(callee).kind() {
                ty::FnPtr(_, header) => Some(header.abi()),
                ty::FnDef(id, _) => Some(signature_abi(id)),
                _ => None,
            },
            ExprKind::MethodCall(..) => self
                .types
                .type_dependent_def_id(expr.hir_id)
                .map(signature_abi),
            _ => None,
        };
        if abi.is_some_and(|abi| !abi.is_rustic_abi()) {
            return ControlFlow::Break(());
        }
        intravisit::walk_expr(self, expr)
    }
}
