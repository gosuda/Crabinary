#![cfg_attr(feature = "reference", feature(rustc_private))]

//! The compiler-private adapter for the pinned Rust toolchain.

#[cfg(feature = "reference")]
extern crate rustc_abi;
#[cfg(feature = "reference")]
extern crate rustc_ast;
#[cfg(feature = "reference")]
extern crate rustc_attr_ir;
#[cfg(feature = "reference")]
extern crate rustc_codegen_ssa;
#[cfg(feature = "reference")]
extern crate rustc_data_structures;
#[cfg(feature = "reference")]
extern crate rustc_driver;
#[cfg(feature = "reference")]
extern crate rustc_hir;
#[cfg(feature = "reference")]
extern crate rustc_interface;
#[cfg(feature = "reference")]
extern crate rustc_metadata;
#[cfg(feature = "reference")]
extern crate rustc_middle;
#[cfg(feature = "reference")]
extern crate rustc_session;
#[cfg(feature = "reference")]
extern crate rustc_span;
#[cfg(feature = "reference")]
extern crate rustc_structures;
#[cfg(feature = "reference")]
extern crate rustc_symbol_mangling;
#[cfg(feature = "reference")]
extern crate rustc_target;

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
/// The product code generation backend driving B5 projection and FFI callbacks.
#[cfg(feature = "reference")]
pub mod product;
/// Monomorphic B5 projection from pinned compiler structures to `instance`.
#[cfg(feature = "reference")]
pub mod project;
