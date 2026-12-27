#![cfg_attr(feature = "reference", feature(rustc_private))]

//! The compiler-private adapter for the pinned Rust toolchain.
//!
//! The `reference` feature builds the adapter. Without it the crate builds on stable Rust and its
//! entry refuses every call.

/// The adapter backend implementation.
#[cfg(feature = "reference")]
pub mod backend;
/// The adapter detection logic.
pub mod detect;
/// The adapter C entry and callback ABI.
#[cfg(feature = "reference")]
pub mod entry;
/// The stable stand-in for the adapter entry.
#[cfg(not(feature = "reference"))]
#[path = "stub.rs"]
pub mod entry;
#[cfg(feature = "reference")]
extern crate rustc_abi;
#[cfg(feature = "reference")]
extern crate rustc_attr_ir;
#[cfg(feature = "reference")]
extern crate rustc_hir;
#[cfg(feature = "reference")]
extern crate rustc_middle;
#[cfg(feature = "reference")]
extern crate rustc_span;
#[cfg(feature = "reference")]
extern crate rustc_target;
#[cfg(feature = "reference")]
pub mod project;
