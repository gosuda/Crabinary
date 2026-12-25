//! Capability detection for one unit, before generation starts (S1 task 11).
//!
//! Detection reads session options and instance bodies that the caller
//! supplies as plain parameters. It maps each construct through the total
//! table of S1 and reports the first required capability that has no grant
//! as a [`CapabilityMiss`]. A unit that needs no code generation (D22)
//! requires no `generate.*` capability.

use std::collections::BTreeSet;
use std::path::PathBuf;

use instance::abi::{AbiRecord, AbiRecords, ArgAbi, PassMode, Reg, RegKind};
use instance::body::{Body, BodyKind, SymbolKind};
use instance::layout::{Layout, LayoutTable, Repr, Scalar};
use instance::mir::{Block, Rvalue, StatementKind};
use instance::record::InstanceBody;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use receipt::capability::{
    Capability, CapabilityMiss, LtoRequested, capability_for_generate_construct,
    generate_arch_capability, generate_debug_vars_capability, lto_requested, lto_required,
};
use receipt::digest::Digest;
use receipt::keys::UnitKey;

/// The session options detection reads, as simple parameters.
#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// The finalized compiler arguments of the unit.
    pub args: Vec<String>,
    /// Whether the unit needs code generation (D22).
    pub needs_codegen: bool,
    /// Whether the profile uses `panic=unwind`.
    pub panic_unwind: bool,
    /// Whether the caller asks for variable debug records (D19).
    pub debug_vars: bool,
}

impl SessionOptions {
    /// Options from finalized arguments, deriving the code-generation need
    /// from the effective `--emit` set. Neither `panic_unwind` nor
    /// `debug_vars` is set; set the corresponding public field afterwards
    /// if a unit needs one of them (or both).
    #[must_use]
    pub fn from_args(args: Vec<String>) -> Self {
        Self::build(args, false, false)
    }

    /// Options from finalized arguments for a `panic=unwind` profile,
    /// deriving the code-generation need from the effective `--emit` set.
    /// `debug_vars` is not set; set the corresponding public field
    /// afterwards if the unit needs it as well.
    #[must_use]
    pub fn with_panic_unwind(args: Vec<String>) -> Self {
        Self::build(args, true, false)
    }

    /// Options from finalized arguments asking for variable debug records
    /// (D19), deriving the code-generation need from the effective
    /// `--emit` set. `panic_unwind` is not set; set the corresponding
    /// public field afterwards if the unit needs it as well.
    #[must_use]
    pub fn with_debug_vars(args: Vec<String>) -> Self {
        Self::build(args, false, true)
    }

    /// Build options from finalized arguments and the session facts.
    fn build(args: Vec<String>, panic_unwind: bool, debug_vars: bool) -> Self {
        let needs_codegen = needs_codegen_of(&args);
        Self {
            args,
            needs_codegen,
            panic_unwind,
            debug_vars,
        }
    }
}

/// Whether the finalized arguments need code generation (D22): the effective
/// output set holds an output other than `metadata` or `dep-info`. No
/// `--emit` means the default output, which needs code generation.
#[must_use]
pub fn needs_codegen_of(args: &[String]) -> bool {
    let values: Vec<&str> = args
        .iter()
        .filter_map(|arg| arg.strip_prefix("--emit="))
        .chain(
            args.windows(2)
                .filter(|pair| pair[0] == "--emit")
                .map(|pair| pair[1].as_str()),
        )
        .collect();
    values.is_empty() || values.iter().any(|value| emit_needs_codegen(value))
}

/// Whether one `--emit` value names an output that needs code generation.
fn emit_needs_codegen(value: &str) -> bool {
    value
        .split(',')
        .map(|entry| entry.split('=').next().unwrap_or_default())
        .any(|kind| !matches!(kind, "metadata" | "dep-info"))
}

/// The `-C opt-level` value of the finalized arguments, or `0` when absent.
#[must_use]
pub fn opt_level_of(args: &[String]) -> &str {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if let Some(value) = arg
            .strip_prefix("-Copt-level=")
            .or_else(|| arg.strip_prefix("--codegen-opt-level="))
        {
            return value;
        }
        if matches!(arg.as_str(), "-Copt-level" | "--codegen-opt-level")
            && let Some(value) = rest.next()
        {
            return value;
        }
        if matches!(arg.as_str(), "-C" | "--codegen")
            && let Some(value) = rest.next()
            && let Some(level) = value.strip_prefix("opt-level=")
        {
            return level;
        }
    }
    "0"
}

/// Whether the finalized arguments enable instrumented coverage.
#[must_use]
pub fn instrument_coverage_of(args: &[String]) -> bool {
    if args
        .first()
        .is_some_and(|arg| is_joined_instrument_coverage(arg))
    {
        return true;
    }
    args.windows(2).any(|pair| {
        is_joined_instrument_coverage(&pair[1])
            || (pair[0] == "-C" && pair[1].starts_with("instrument-coverage"))
    })
}

/// The LTO requested for the unit receipt (D45).
#[must_use]
pub fn requested_lto(options: &SessionOptions) -> LtoRequested {
    lto_requested(&options.args)
}

/// Whether one argument is a joined instrument-coverage flag.
fn is_joined_instrument_coverage(arg: &str) -> bool {
    arg.starts_with("-Cinstrument-coverage") || arg.starts_with("--codegen-instrument-coverage")
}

/// The capability of one intrinsic call. `generate` rejects an intrinsic
/// without a lowering as `generate.unknown`, never as a run-time trap (D45).
#[must_use]
pub fn intrinsic_capability(name: &str) -> Capability {
    if let Some(rest) = name.strip_prefix("llvm.x86.") {
        return match rest.split('.').next() {
            Some(feature) => generate_arch_capability(feature),
            None => capability_for_generate_construct("unknown"),
        };
    }
    if name.starts_with("atomic") {
        return capability_for_generate_construct("atomic");
    }
    if name.contains("coroutine") {
        return capability_for_generate_construct("coroutine");
    }
    capability_for_generate_construct("call")
}

/// Whether a scalar is a 128-bit integer.
fn is_i128(scalar: Scalar) -> bool {
    matches!(scalar, Scalar::Int { bits: 128, .. })
}

/// Whether a scalar is a boolean, pointer, or integer scalar of a width
/// the lowering produces (8, 16, 32, 64, or 128 bits).
fn is_integer_scalar(scalar: Scalar) -> bool {
    matches!(
        scalar,
        Scalar::Pointer
            | Scalar::Bool
            | Scalar::Int {
                bits: 8 | 16 | 32 | 64 | 128,
                ..
            }
    )
}

/// Whether a layout repr holds a 128-bit integer scalar.
fn repr_is_i128(repr: &Repr) -> bool {
    match repr {
        Repr::Scalar(scalar) => is_i128(*scalar),
        Repr::ScalarPair(first, second) => is_i128(*first) || is_i128(*second),
        Repr::Memory(_) | Repr::Vector { .. } => false,
    }
}

/// Whether a variadic record needs the `c-variadic-call` capability: some
/// argument past the fixed arguments is not passed as an integer under its
/// pass mode. A missing layout counts, because the lowering would refuse it.
fn variadic_needs_capability(record: &AbiRecord, layouts: &LayoutTable) -> bool {
    record
        .args
        .iter()
        .skip(
            usize::try_from(record.fixed_count)
                .ok()
                .unwrap_or(usize::MAX),
        )
        .any(|arg| match layouts.get(arg.layout) {
            Some(layout) => !variadic_arg_is_integer(arg, layout),
            None => true,
        })
}

/// Whether a variadic argument is passed as an integer under its pass mode,
/// for the layout it carries.
fn variadic_arg_is_integer(arg: &ArgAbi, layout: &Layout) -> bool {
    match &arg.mode {
        PassMode::Ignore => true,
        PassMode::Direct(_) => {
            matches!(&layout.repr, Repr::Scalar(scalar) if is_integer_scalar(*scalar))
        }
        PassMode::Pair(..) => matches!(
            &layout.repr,
            Repr::ScalarPair(first, second)
                if is_integer_scalar(*first) && is_integer_scalar(*second)
        ),
        PassMode::Cast { pad_i32, cast } => {
            !*pad_i32
                && cast.prefix.iter().all(cast_reg_is_integer)
                && (cast.rest_size == 0 || cast_reg_is_integer(&cast.rest))
        }
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } => !*unsized_meta && stack_align.is_none_or(|align| align <= 8),
    }
}

/// Whether a cast register is an integer register of 1, 2, 4, or 8 bytes.
fn cast_reg_is_integer(reg: &Reg) -> bool {
    matches!((reg.kind, reg.size), (RegKind::Integer, 1 | 2 | 4 | 8))
}

/// Add the capability for a thread-local static, if the body has one.
fn add_static_capability(body: &Body, required: &mut BTreeSet<Capability>) {
    if let BodyKind::Static(data) = body.kind
        && data.thread_local
    {
        required.insert(capability_for_generate_construct("thread-local"));
    }
    for symbol in &body.symbols {
        if symbol.kind == SymbolKind::ThreadLocal {
            required.insert(capability_for_generate_construct("thread-local"));
        }
    }
}

/// Add the `generate.unwind` capability.
fn add_unwind_capability(required: &mut BTreeSet<Capability>) {
    required.insert(capability_for_generate_construct("unwind"));
}

/// Add the `generate.unwind` capability a call requires, if its unwind
/// action needs one.
fn add_call_unwind_capability(unwind: UnwindAction, required: &mut BTreeSet<Capability>) {
    if matches!(unwind, UnwindAction::Cleanup(_) | UnwindAction::Continue) {
        add_unwind_capability(required);
    }
}

/// Add the capability one statement requires, if any.
fn statement_capability(kind: &StatementKind, required: &mut BTreeSet<Capability>) {
    if let StatementKind::Assign {
        value: Rvalue::ThreadLocalAddress(_),
        ..
    } = kind
    {
        required.insert(capability_for_generate_construct("thread-local"));
    }
}

/// Add the capabilities one block requires.
fn block_capabilities(block: &Block, required: &mut BTreeSet<Capability>) {
    for statement in &block.statements {
        statement_capability(&statement.kind, required);
    }
    match &block.terminator.kind {
        TerminatorKind::Resume => add_unwind_capability(required),
        TerminatorKind::Call {
            callee: Callee::Intrinsic { name, .. },
            unwind,
            ..
        } => {
            required.insert(intrinsic_capability(name));
            add_call_unwind_capability(*unwind, required);
        }
        _ => {}
    }
}

/// The capabilities one body requires: `core` for its code, plus the named
/// capability of each construct the body table maps elsewhere.
fn body_capabilities(body: &Body, required: &mut BTreeSet<Capability>) {
    add_static_capability(body, required);
    let Some(code) = body.code() else {
        return;
    };
    required.insert(capability_for_generate_construct("call"));
    for block in &code.blocks {
        block_capabilities(block, required);
    }
}

/// Add the capabilities the ABI records require.
fn abi_capabilities(body: &Body, records: &[AbiRecord], required: &mut BTreeSet<Capability>) {
    for record in records {
        if record.variadic && variadic_needs_capability(record, &body.layouts) {
            required.insert(capability_for_generate_construct("c-variadic-call"));
        }
        if record.can_unwind {
            add_unwind_capability(required);
        }
    }
    for arg in records
        .iter()
        .flat_map(|record| record.args.iter().chain(std::iter::once(&record.ret)))
    {
        if let Some(layout) = body.layouts.get(arg.layout)
            && repr_is_i128(&layout.repr)
        {
            required.insert(capability_for_generate_construct("abi-i128"));
        }
    }
}

/// Every capability the session and instance bodies require, sorted.
/// A unit that needs no code generation requires none (D22).
#[must_use]
pub fn required_capabilities(
    options: &SessionOptions,
    pairs: &[(InstanceBody, AbiRecords)],
) -> Vec<Capability> {
    let mut required = BTreeSet::new();
    if !options.needs_codegen {
        return Vec::new();
    }
    if options.panic_unwind {
        required.insert(capability_for_generate_construct("unwind"));
    }
    if lto_required(&options.args) {
        required.insert(capability_for_generate_construct("lto"));
    }
    if instrument_coverage_of(&options.args) {
        required.insert(capability_for_generate_construct("instrument-coverage"));
    }
    if options.debug_vars {
        required.insert(generate_debug_vars_capability(opt_level_of(&options.args)));
    }
    for (body, records) in pairs {
        body_capabilities(body.body(), &mut required);
        abi_capabilities(body.body(), &records.0, &mut required);
    }
    required.into_iter().collect()
}

/// The required capabilities, or a miss for the first one without a grant.
///
/// # Errors
/// Returns a [`CapabilityMiss`] for the first required capability that has
/// no grant.
pub fn check_grants(
    unit_key: UnitKey,
    options: &SessionOptions,
    pairs: &[(InstanceBody, AbiRecords)],
    sources: Vec<(PathBuf, Digest)>,
    granted: &BTreeSet<Capability>,
) -> Result<Vec<Capability>, CapabilityMiss> {
    let required = required_capabilities(options, pairs);
    for capability in &required {
        if !granted.contains(capability) {
            return Err(CapabilityMiss::new(unit_key, capability.clone(), sources));
        }
    }
    Ok(required)
}
