//! The host portability seam of D61.
//!
//! S1 places host identity, pin layout, host-artifact naming, artifact storage
//! identity, executable discovery, process inspection, isolation, termination,
//! descriptor paths, exit classification, deadline execution and filesystem
//! primitives here.
//! Supervision policy, slot locks, file events and target readiness probes
//! enter with the crates that own those behaviors. Callers pass
//! compilation-target triples themselves; this crate never substitutes the
//! host triple for one.

#![forbid(unsafe_code)]

/// Executable, object and dynamic-library naming and discovery.
pub mod artifact;
/// Host filesystem primitives.
pub mod fs;
/// Host identity, pin layout and host-component names.
pub mod host;
/// Host process identity, inspection, isolation and termination.
pub mod process;
