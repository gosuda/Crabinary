//! The requested LTO mode of a unit (D45).

use crate::lane::GenerationLane;

/// The requested LTO mode of a unit (D45).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LtoRequested {
    /// No LTO.
    None,
    /// Automatic local `ThinLTO` over the codegen units of this unit.
    ThinLocal,
    /// Explicit inter-crate `ThinLTO`.
    Thin,
    /// Explicit fat LTO.
    Fat,
    /// The unit supplies bitcode to an LTO consumer (cases (b) and (c) of D45).
    Bitcode,
}

impl LtoRequested {
    /// The receipt name of the mode.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            LtoRequested::None => "none",
            LtoRequested::ThinLocal => "thin-local",
            LtoRequested::Thin => "thin",
            LtoRequested::Fat => "fat",
            LtoRequested::Bitcode => "bitcode",
        }
    }

    /// The performed mode (D45): `none` for `ProductCode`, else the request.
    #[must_use]
    pub fn performed(self, lane: &GenerationLane) -> LtoRequested {
        match lane {
            GenerationLane::ProductCode => LtoRequested::None,
            GenerationLane::ReferenceCode { .. } => self,
        }
    }
}

/// The compiler flags the LTO rules read.
#[derive(Clone, Copy)]
enum Flag {
    Codegen,
    Unstable,
    CrateType,
    Emit,
    Output,
    Optimize,
}

/// Each flag as `(exact spelling, attached-value prefix, flag)`.
const FLAG_SPELLINGS: [(&str, &str, Flag); 7] = [
    ("-C", "-C", Flag::Codegen),
    ("--codegen", "--codegen=", Flag::Codegen),
    ("-Z", "-Z", Flag::Unstable),
    ("--crate-type", "--crate-type=", Flag::CrateType),
    ("--emit", "--emit=", Flag::Emit),
    ("-o", "-o", Flag::Output),
    ("-O", "-O", Flag::Optimize),
];

/// The flag of one argument and its attached value, if it has one.
fn split_flag(arg: &str) -> Option<(Flag, Option<&str>)> {
    FLAG_SPELLINGS.iter().find_map(|&(exact, prefix, flag)| {
        if arg == exact {
            return Some((flag, None));
        }
        let attached = arg
            .strip_prefix(prefix)
            .map(|value| value.trim_start_matches('='))
            .filter(|value| !value.is_empty());
        attached.map(|value| (flag, Some(value)))
    })
}

/// A rustc boolean option value; an absent value means `true`.
fn bool_value(value: Option<&str>) -> Option<bool> {
    match value {
        None | Some("y" | "yes" | "on" | "true") => Some(true),
        Some("n" | "no" | "off" | "false") => Some(false),
        Some(_) => None,
    }
}

/// The value of `-C lto`.
#[derive(Clone, Copy, Default)]
enum LtoCli {
    #[default]
    Unspecified,
    Off,
    Fat,
    Thin,
}

fn lto_cli(value: Option<&str>) -> Option<LtoCli> {
    match value {
        Some("thin") => Some(LtoCli::Thin),
        Some("fat") => Some(LtoCli::Fat),
        other => bool_value(other).map(|on| if on { LtoCli::Fat } else { LtoCli::Off }),
    }
}

/// What the finalized arguments say about LTO.
#[derive(Default)]
struct LtoArgs<'a> {
    cli: LtoCli,
    plugin: bool,
    embed_bitcode: Option<bool>,
    rlib: bool,
    units: Option<usize>,
    opt_level: Option<&'a str>,
    thinlto: Option<bool>,
    incompatible_emit: bool,
}

impl<'a> LtoArgs<'a> {
    fn apply(&mut self, flag: Flag, value: &'a str) {
        match flag {
            Flag::Codegen => self.apply_codegen(value),
            Flag::Unstable => self.apply_unstable(value),
            Flag::CrateType => self.rlib |= value.split(',').any(|kind| kind == "rlib"),
            Flag::Emit => self.incompatible_emit |= value.split(',').any(is_single_unit_emit),
            Flag::Output | Flag::Optimize => {}
        }
    }

    fn apply_codegen(&mut self, text: &'a str) {
        let (key, value) = split_option(text);
        match key {
            "lto" => self.cli = lto_cli(value).unwrap_or(self.cli),
            "linker-plugin-lto" => self.plugin = bool_value(value).unwrap_or(true),
            "embed-bitcode" => self.embed_bitcode = bool_value(value),
            "codegen-units" => self.units = value.and_then(|units| units.parse().ok()),
            "opt-level" => self.opt_level = value,
            _ => {}
        }
    }

    fn apply_unstable(&mut self, text: &str) {
        let (key, value) = split_option(text);
        if key == "thinlto" {
            self.thinlto = bool_value(value);
        }
    }
}

fn parse_lto_args(args: &[String]) -> LtoArgs<'_> {
    let mut parsed = LtoArgs::default();
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        let Some((flag, attached)) = split_flag(arg) else {
            continue;
        };
        step_lto_arg(&mut parsed, &mut rest, flag, attached);
    }
    parsed
}

fn step_lto_arg<'a>(
    parsed: &mut LtoArgs<'a>,
    rest: &mut impl Iterator<Item = &'a str>,
    flag: Flag,
    attached: Option<&'a str>,
) {
    match flag {
        Flag::Optimize => parsed.opt_level = Some("3"),
        _ => {
            if let Some(value) = attached.or_else(|| rest.next()) {
                parsed.apply(flag, value);
            }
        }
    }
}

fn split_option(text: &str) -> (&str, Option<&str>) {
    match text.split_once('=') {
        Some((key, value)) => (key, Some(value)),
        None => (text, None),
    }
}

/// Whether an `--emit` entry cannot span several codegen units.
fn is_single_unit_emit(entry: &str) -> bool {
    let kind = split_option(entry).0;
    matches!(
        kind,
        "asm" | "llvm-bc" | "llvm-ir" | "mir" | "obj" | "thin-link-bitcode"
    )
}

impl LtoArgs<'_> {
    fn supplies_bitcode(&self) -> bool {
        let rlib_bitcode =
            self.rlib && self.embed_bitcode != Some(false) && !matches!(self.cli, LtoCli::Off);
        self.plugin || rlib_bitcode
    }

    /// Whether the pin turns local `ThinLTO` off for the requested outputs.
    fn local_thinlto_forced_off(&self) -> bool {
        self.incompatible_emit
    }

    /// The mode without `-C lto`, by the pin's `Session::lto`.
    fn automatic_mode(&self) -> LtoRequested {
        if self.local_thinlto_forced_off() {
            return LtoRequested::None;
        }
        let optimized = self.opt_level.is_some_and(|level| level != "0");
        let enabled = self.thinlto.unwrap_or(self.units != Some(1) && optimized);
        if enabled {
            LtoRequested::ThinLocal
        } else {
            LtoRequested::None
        }
    }
}

/// Whether the unit requires `generate.lto` (D45), from its finalized
/// compiler arguments. The caller applies this only to a unit that needs
/// code generation (D22). True exactly in cases (a), (b) and (c) of D45.
#[must_use]
pub fn lto_required(args: &[String]) -> bool {
    let parsed = parse_lto_args(args);
    matches!(parsed.cli, LtoCli::Fat | LtoCli::Thin) || parsed.supplies_bitcode()
}

/// The requested LTO mode (D45), from finalized compiler arguments by the
/// mode rule of the pin with `ThinLTO` support, or `bitcode` in cases (b)
/// and (c). A bitcode case takes precedence over an explicit mode.
#[must_use]
pub fn lto_requested(args: &[String]) -> LtoRequested {
    let parsed = parse_lto_args(args);
    if parsed.supplies_bitcode() {
        return LtoRequested::Bitcode;
    }
    match parsed.cli {
        LtoCli::Off => LtoRequested::None,
        LtoCli::Fat => LtoRequested::Fat,
        LtoCli::Thin => LtoRequested::Thin,
        LtoCli::Unspecified => parsed.automatic_mode(),
    }
}
