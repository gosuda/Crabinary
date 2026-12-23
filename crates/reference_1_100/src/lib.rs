#![feature(rustc_private)]

//! The compiler-private adapter for the pinned Rust toolchain.

/// The adapter backend implementation.
pub mod backend;
/// The adapter detection logic.
pub mod detect;
/// The adapter C entry and callback ABI.
pub mod entry;
