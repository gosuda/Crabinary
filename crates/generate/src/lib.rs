//! The `generate` seam over Cranelift (D1, S1 tasks 14 and 15).
//!
//! [`generate`] lowers one verified instance body with its call ABI records
//! to a [`CodeRecord`]. It reads only its three arguments. A construct
//! without a lowering returns `Err(capability)` naming the owning
//! `generate.*` capability, never a panic.

#![forbid(unsafe_code)]

mod abi;
mod dwarf;
mod emit;
mod lines;
mod lower;
mod object;
mod record;
#[cfg(test)]
mod tests;
mod unwind;
mod variadic;

use instance::abi::AbiRecords;
use instance::key::Options;
use instance::record::InstanceBody;
use receipt::capability::Capability;
pub use record::{
    CodeRecord, RecordError, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind,
    SymbolLinkage, SymbolRecord,
};

/// Lowers one instance to relocatable machine code (S1 tasks 14 and 15).
///
/// `body` must come from `instance::verify`; its type makes an unverified
/// body unrepresentable here. Unsupported constructs return the capability
/// that owns them (`generate.unknown` for a construct with no entry).
///
/// # Errors
///
/// Returns `Err(capability)` for a construct without a lowering.
pub fn generate(
    body: InstanceBody,
    abis: AbiRecords,
    options: Options,
) -> Result<CodeRecord, Capability> {
    lower::generate(body, abis, options)
}
