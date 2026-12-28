//! Call ABI records. The producer takes them from the reference compiler; the
//! generator computes none.

use crate::layout::{Layout, LayoutId, Repr, Scalar};
use crate::wire::{wire_enum, wire_newtype, wire_struct};

/// The index of a record in [`AbiRecords`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AbiId(pub u32);

/// The call ABI records of one instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AbiRecords(pub Vec<AbiRecord>);

impl AbiRecords {
    /// The record with this index.
    #[must_use]
    pub fn get(&self, id: AbiId) -> Option<&AbiRecord> {
        self.0.get(usize::try_from(id.0).ok()?)
    }
}

/// The `promoted` entries of the arguments from `fixed_count` on.
#[must_use]
pub fn promotions(layouts: &[Layout], args: &[ArgAbi], fixed_count: u32) -> Vec<Option<Scalar>> {
    let fixed = usize::try_from(fixed_count).unwrap_or(usize::MAX);
    args.iter()
        .skip(fixed)
        .map(|arg| {
            let index = usize::try_from(arg.layout.0).ok()?;
            match (&arg.mode, &layouts.get(index)?.repr) {
                (PassMode::Direct(_), &Repr::Scalar(scalar)) => Some(promote(scalar)),
                _ => None,
            }
        })
        .collect()
}

/// C default argument promotions: an integer below `int` widens to `int`,
/// and `float` widens to `double`.
fn promote(scalar: Scalar) -> Scalar {
    match scalar {
        Scalar::Bool => Scalar::Int {
            bits: 32,
            signed: false,
        },
        Scalar::Int { bits, signed } => Scalar::Int {
            bits: bits.max(32),
            signed,
        },
        Scalar::Float { bits } => Scalar::Float { bits: bits.max(64) },
        Scalar::Pointer => Scalar::Pointer,
    }
}

/// How one call signature passes its values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbiRecord {
    /// The calling convention.
    pub convention: Convention,
    /// Every argument, variadic ones included, in order.
    pub args: Vec<ArgAbi>,
    /// The return value.
    pub ret: ArgAbi,
    /// Whether the signature is C variadic.
    pub variadic: bool,
    /// The count of non-variadic arguments; `args.len()` without `variadic`.
    pub fixed_count: u32,
    /// The C type of each argument past `fixed_count` as the callee reads it: a
    /// directly passed scalar after the default argument promotions, `None`
    /// when the pass mode already names the registers. Empty without
    /// `variadic`.
    pub promoted: Vec<Option<Scalar>>,
    /// Whether the call may unwind.
    pub can_unwind: bool,
}

/// A calling convention of x86-64 Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Convention {
    /// The unstable Rust convention.
    Rust,
    /// The platform C convention.
    C,
    /// `extern "rust-cold"`.
    Cold,
    /// `extern "rust-preserve-none"`.
    PreserveNone,
    /// `extern "sysv64"`.
    SysV64,
    /// `extern "win64"`.
    Win64,
}

/// One argument or return value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArgAbi {
    /// The value type.
    pub layout: LayoutId,
    /// How the value is passed.
    pub mode: PassMode,
}

/// How a value is passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassMode {
    /// Not passed.
    Ignore,
    /// One register with the given extension.
    Direct(Extension),
    /// The two parts of a scalar pair.
    Pair(Extension, Extension),
    /// Reinterpreted as the registers of a cast target.
    Cast {
        /// Whether an `i32` padding argument precedes the value.
        pad_i32: bool,
        /// The registers.
        cast: CastTarget,
    },
    /// Through a pointer.
    Indirect {
        /// The stack alignment when the value is passed on the stack (byval).
        stack_align: Option<u64>,
        /// Whether unsized metadata is passed as a second value.
        unsized_meta: bool,
    },
}

/// The integer extension of a register value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extension {
    /// Upper bits are unspecified.
    None,
    /// Zero extension.
    Zero,
    /// Sign extension.
    Sign,
}

/// The registers of a cast value: the prefix, then `rest` repeated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastTarget {
    /// The leading registers.
    pub prefix: Vec<Reg>,
    /// The offset of `rest` from the start of the value, when not after the prefix.
    pub rest_offset: Option<u64>,
    /// The unit register of the rest.
    pub rest: Reg,
    /// The total byte count of the rest.
    pub rest_size: u64,
    /// Whether the rest registers must be consecutive.
    pub rest_consecutive: bool,
}

/// One register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reg {
    /// The register class.
    pub kind: RegKind,
    /// The byte count.
    pub size: u64,
}

/// A register class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegKind {
    /// A general-purpose register.
    Integer,
    /// A floating-point register.
    Float,
    /// A vector register.
    Vector,
}

wire_newtype!(AbiId, AbiRecords);
wire_struct!(AbiRecord {
    convention,
    args,
    ret,
    variadic,
    fixed_count,
    promoted,
    can_unwind
});
wire_struct!(ArgAbi { layout, mode });
wire_struct!(CastTarget {
    prefix,
    rest_offset,
    rest,
    rest_size,
    rest_consecutive
});
wire_struct!(Reg { kind, size });
wire_enum!(Convention {
    0 => Rust,
    1 => C,
    2 => Cold,
    3 => PreserveNone,
    4 => SysV64,
    5 => Win64,
});
wire_enum!(PassMode {
    0 => Ignore,
    1 => Direct(extension),
    2 => Pair(first, second),
    3 => Cast { pad_i32, cast },
    4 => Indirect { stack_align, unsized_meta },
});
wire_enum!(Extension { 0 => None, 1 => Zero, 2 => Sign });
wire_enum!(RegKind { 0 => Integer, 1 => Float, 2 => Vector });
