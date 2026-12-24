//! The `generate` seam over Cranelift (D1, S1 task 14).
//!
//! [`generate`] lowers one verified instance body with its call ABI records
//! to a [`CodeRecord`]. It reads only its three arguments. A construct
//! without a lowering returns `Err(capability)` naming the owning
//! `generate.*` capability, never a panic. Object emission covers the
//! little-endian 64-bit ELF rows; another object format is unsupported rather
//! than emitted as ELF.

#![forbid(unsafe_code)]

mod abi;
mod lower;
mod record;
#[cfg(test)]
mod tests;

use instance::abi::AbiRecords;
use instance::key::Options;
use instance::record::InstanceBody;
use receipt::capability::Capability;
pub use record::{
    CodeRecord, RecordError, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind,
    SymbolLinkage, SymbolRecord,
};

/// Lowers one instance to relocatable machine code (S1 task 14).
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
