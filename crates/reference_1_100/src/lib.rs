#![feature(rustc_private)]

//! The compiler-private adapter for the pinned Rust toolchain.

/// The adapter backend implementation.
pub mod backend;
/// The adapter detection logic.
pub mod detect;
/// The adapter C entry and callback ABI.
pub mod entry;
extern crate rustc_abi;
extern crate rustc_attr_ir;
extern crate rustc_hir;
extern crate rustc_middle;
extern crate rustc_span;
extern crate rustc_target;
pub mod project;
