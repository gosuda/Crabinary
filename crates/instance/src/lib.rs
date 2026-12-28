//! B5 instance types, layout records, ABI records, verifier and serialization.
//!
//! A producer builds a [`record::RawInstance`]. [`verify::verify`] is the one
//! constructor of [`record::InstanceBody`]. No type names a compiler type.
#![forbid(unsafe_code)]

/// The binary codec; defined first because the other modules use its macros.
mod wire;

/// Call ABI records.
pub mod abi;
/// The instance body: symbol, tables and code.
pub mod body;
/// Binary callback packets shared by the role and adapter.
pub mod callback;
/// Evaluated constants, allocations and relocations.
pub mod constant;
/// Generation options and the instance key.
pub mod key;
/// Layout records.
pub mod layout;
/// Blocks, statements, places, operands and rvalues.
pub mod mir;
/// The unverified and verified instance and its bytes.
pub mod record;
/// Block terminators: jumps, calls and unwinding.
pub mod terminator;
/// The verifier.
pub mod verify;

#[cfg(test)]
mod tests;
