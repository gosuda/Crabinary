//! The S1 `generate.*` capability names and construct table (D45).

use super::{Capability, Owner};

/// Every non-`arch` `generate.*` capability name of S1, sorted (D45).
pub const GENERATE_CAPABILITY_NAMES: &[&str] = &[
    "abi-i128",
    "atomics",
    "c-variadic",
    "core",
    "coroutines",
    "coverage",
    "debug-vars",
    "debug-vars-optimized",
    "global-asm",
    "inline-asm",
    "lto",
    "tail-calls",
    "tls",
    "unknown",
    "unwind",
];

/// Every x86-64 target feature that gates an intrinsic in
/// `core::arch::x86_64` (the pin `X86_FEATURES` names that an `enable`
/// attribute in stdarch `x86` or `x86_64` sources gates), sorted.
pub const GENERATE_ARCH_FEATURES: &[&str] = &[
    "adx",
    "aes",
    "amx-avx512",
    "amx-bf16",
    "amx-complex",
    "amx-fp16",
    "amx-fp8",
    "amx-int8",
    "amx-movrs",
    "amx-tile",
    "avx",
    "avx10.2",
    "avx2",
    "avx512bf16",
    "avx512bitalg",
    "avx512bw",
    "avx512cd",
    "avx512dq",
    "avx512f",
    "avx512fp16",
    "avx512ifma",
    "avx512vbmi",
    "avx512vbmi2",
    "avx512vl",
    "avx512vnni",
    "avx512vp2intersect",
    "avx512vpopcntdq",
    "avxifma",
    "avxneconvert",
    "avxvnni",
    "avxvnniint16",
    "avxvnniint8",
    "bmi1",
    "bmi2",
    "clflushopt",
    "cmpxchg16b",
    "f16c",
    "fma",
    "fxsr",
    "gfni",
    "kl",
    "lzcnt",
    "movrs",
    "pclmulqdq",
    "popcnt",
    "rdrand",
    "rdseed",
    "rtm",
    "sha",
    "sha512",
    "sm3",
    "sm4",
    "sse",
    "sse2",
    "sse3",
    "sse4.1",
    "sse4.2",
    "sse4a",
    "ssse3",
    "tbm",
    "vaes",
    "vpclmulqdq",
    "widekl",
    "xsave",
    "xsavec",
    "xsaveopt",
    "xsaves",
];

/// The total table of S1 generation constructs to one `generate.*` capability
/// name (D45). `core` holds each construct `generate` lowers that no other
/// named capability covers. A construct with no entry maps to `unknown`.
pub const GENERATE_CONSTRUCT_CAPABILITIES: &[(&str, &str)] = &[
    ("arithmetic", "core"),
    ("memory-access", "core"),
    ("control-flow", "core"),
    ("call", "core"),
    ("return", "core"),
    ("cast", "core"),
    ("aggregate", "core"),
    ("scalar-constant", "core"),
    ("global-access", "core"),
    ("drop-glue", "core"),
    ("line-info", "core"),
    ("unwind", "unwind"),
    ("abi-i128", "abi-i128"),
    ("coroutine", "coroutines"),
    ("coroutine-yield", "coroutines"),
    ("coroutine-drop", "coroutines"),
    ("tail-call", "tail-calls"),
    ("thread-local", "tls"),
    ("atomic", "atomics"),
    ("c-variadic-call", "c-variadic"),
    ("inline-asm", "inline-asm"),
    ("global-asm", "global-asm"),
    ("naked-asm", "unknown"),
    ("asm-label-operand", "unknown"),
    ("asm-multiple-targets", "unknown"),
    ("instrument-coverage", "coverage"),
    ("lto", "lto"),
    ("debug-vars", "debug-vars"),
    ("debug-vars-optimized", "debug-vars-optimized"),
    ("unknown", "unknown"),
];

fn generate_capability(name: &str) -> Capability {
    match Capability::new(Owner::Generate, name) {
        Ok(capability) => capability,
        Err(_) => Capability {
            owner: Owner::Generate,
            name: "unknown".into(),
        },
    }
}

/// The named `generate` capability, or `generate.unknown` for a name outside
/// the S1 list. `generate.unknown` never has a grant (D45).
#[must_use]
pub fn generate_named_capability(name: &str) -> Capability {
    if GENERATE_CAPABILITY_NAMES.contains(&name) {
        return generate_capability(name);
    }
    generate_capability("unknown")
}

/// The `generate.arch-<feature>` capability for a gating x86-64 feature, or
/// `generate.unknown` for a feature outside that list.
#[must_use]
pub fn generate_arch_capability(feature: &str) -> Capability {
    if GENERATE_ARCH_FEATURES.contains(&feature) {
        return generate_capability(&format!("arch-{feature}"));
    }
    generate_capability("unknown")
}

/// The capability for one construct of `GENERATE_CONSTRUCT_CAPABILITIES`, or
/// `generate.unknown` for a construct with no table entry (D45).
#[must_use]
pub fn capability_for_generate_construct(construct: &str) -> Capability {
    for (known, capability) in GENERATE_CONSTRUCT_CAPABILITIES {
        if *known == construct {
            return generate_capability(capability);
        }
    }
    generate_capability("unknown")
}

/// The debug-variable capability for the `-C opt-level` value of a unit (D19):
/// `debug-vars` at opt-level 0, `debug-vars-optimized` at every other level.
#[must_use]
pub fn generate_debug_vars_capability(opt_level: &str) -> Capability {
    generate_capability(match opt_level {
        "0" => "debug-vars",
        _ => "debug-vars-optimized",
    })
}
