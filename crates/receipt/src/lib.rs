//! Receipt types shared by the gate and the executable.
#![forbid(unsafe_code)]

/// The candidate view and its decoder.
pub mod candidate;
/// The canonical JSON writer and strict reader.
pub mod canonical;
/// Capabilities, their owners and the used set.
pub mod capability;
/// The one SHA-256 digest type.
pub mod digest;
/// The shipped grant table.
pub mod grant;
/// The pin and the unit key.
pub mod keys;
/// Front and generation lanes.
pub mod lane;
/// Keyed HMAC-SHA256 authentication built on the one SHA-256 digest (D43).
pub mod mac;
/// The receipt.
pub mod receipt;
/// The command request digest.
pub mod request;
/// Receipt revocations.
pub mod revoke;
/// Saved and unsaved snapshots.
pub mod snapshot;
