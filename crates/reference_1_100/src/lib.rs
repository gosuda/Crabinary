#![feature(rustc_private)]

//! The compiler-private adapter for the pinned Rust toolchain.

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_attr_ir;
extern crate rustc_codegen_ssa;
extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_metadata;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;
extern crate rustc_structures;
extern crate rustc_symbol_mangling;
extern crate rustc_target;

/// The adapter backend implementation.
pub mod backend;
/// The adapter detection logic.
pub mod detect;
/// The adapter C entry and callback ABI.
pub mod entry;
/// The product code generation backend driving B5 projection and FFI callbacks.
pub mod product;
/// Monomorphic B5 projection from pinned compiler structures to `instance`.
pub mod project;
