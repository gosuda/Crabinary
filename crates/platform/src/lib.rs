//! The host portability seam of D61.
//!
//! S1 places host identity, pin layout, host-artifact naming, artifact storage
//! identity, executable discovery, process inspection, isolation, termination,
//! descriptor paths, exit classification, deadline execution, filesystem
//! primitives, object inspection and target readiness probes here. Supervision policy, slot locks
//! and file events enter with the crates that own those behaviors. Callers pass
//! compilation-target triples themselves; this crate never substitutes the
//! host triple for one.

#![forbid(unsafe_code)]

/// Executable, object and dynamic-library naming and discovery.
pub mod artifact;
/// Host filesystem primitives.
pub mod fs;
/// Host identity, pin layout and host-component names.
pub mod host;
/// Host object-inspection primitives.
pub mod object;
/// Host process identity, inspection, isolation and termination.
pub mod process;
/// Pin and compilation-target readiness probes.
pub mod readiness;
