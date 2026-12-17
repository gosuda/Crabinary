//! Version-pinned compiler and Cargo layout adapter for `rustc` 1.100.1.

#![feature(rustc_private)]

extern crate rustc_driver;

use std::process::ExitCode;

use crabinary::adapter::{AdapterRequest, AdapterResponse};
use crabinary::error::CrabinaryError;

/// Sysroot recorded at build time from the `rustc` 1.100.1 toolchain.
pub const DEFAULT_SYSROOT: &str = env!("CRABINARY_DEFAULT_SYSROOT");

/// Executes a closure through `rustc_driver`'s exit-code panic catcher to prove linking.
pub fn run_under_driver_guard<F>(action: F) -> ExitCode
where
    F: FnOnce() + std::panic::UnwindSafe,
{
    rustc_driver::catch_with_exit_code(action)
}

/// Dispatches a decoded binary IPC request against the Rust 1.100.1 adapter.
///
/// # Errors
///
/// Returns [`CrabinaryError::Unimplemented`] until Wave 1 implements compilation and inspection.
pub fn dispatch_request(request: &AdapterRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
    match request {
        AdapterRequest::Ping { nonce } => Ok(AdapterResponse::Pong { nonce: *nonce }),
        AdapterRequest::Shutdown => Ok(AdapterResponse::Pong { nonce: 0 }),
        AdapterRequest::CompileUnit(_) => {
            Err(CrabinaryError::Unimplemented("adapter::compile_unit"))
        }
        AdapterRequest::InspectOverlay(_) => {
            Err(CrabinaryError::Unimplemented("adapter::inspect_overlay"))
        }
        AdapterRequest::ProbeCargoLayout { .. } => {
            Err(CrabinaryError::Unimplemented("adapter::probe_cargo_layout"))
        }
        AdapterRequest::SyncOverlay { .. } => {
            Err(CrabinaryError::Unimplemented("adapter::sync_overlay"))
        }
        AdapterRequest::CloseOverlay { .. } => {
            Err(CrabinaryError::Unimplemented("adapter::close_overlay"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Property: `CRABINARY_DEFAULT_SYSROOT` contains `lib/rustlib` and `librustc_driver` executes through `DT_RUNPATH`.
    /// Seam: [`DEFAULT_SYSROOT`] and [`run_under_driver_guard`].
    /// Oracle: filesystem layout of the installed Rust 1.100.1 sysroot and zero exit status from `rustc_driver`.
    /// Fault: missing `rpath` causing runtime dynamic-linker failure when invoking the adapter.
    /// Probe: dropping `-Wl,-rpath` in `build.rs` prevents loading `librustc_driver*.so` at test startup.
    #[test]
    fn sysroot_is_embedded_and_driver_links() {
        assert!(
            std::path::Path::new(DEFAULT_SYSROOT)
                .join("lib/rustlib")
                .is_dir()
        );
        assert_eq!(run_under_driver_guard(|| {}), ExitCode::SUCCESS);
    }

    /// Property: `Ping` echoes arbitrary nonces and unimplemented requests fail closed instead of returning `Ok`.
    /// Seam: [`dispatch_request`].
    /// Oracle: `SPEC.md` `I01` (no false success on unimplemented operations).
    /// Fault: returning a fabricated `Compiled` or `OverlayResult` reply from the Wave 0 adapter stub.
    /// Probe: returning `Ok(Pong)` for `ProbeCargoLayout` fails `matches!(err, Unimplemented(_))`.
    #[test]
    fn ping_round_trips_nonce_and_compile_reports_unimplemented() {
        use crabinary::adapter::{
            CodegenPath, CompileUnitRequest, ConfigId, FallbackReason, InspectOverlayRequest,
            OverlayQuery, SavedDisk, SnapshotHash, UnitId,
        };
        use crabinary::wire::StrListView;

        for nonce in [0, 42, u64::MAX] {
            let pong = dispatch_request(&AdapterRequest::Ping { nonce }).unwrap();
            assert_eq!(pong, AdapterResponse::Pong { nonce });
        }
        let compile = AdapterRequest::CompileUnit(CompileUnitRequest {
            unit_id: UnitId(SnapshotHash::ZERO),
            config_id: ConfigId(SnapshotHash::ZERO),
            snapshot: SavedDisk(SnapshotHash::ZERO),
            codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
            crate_name: "x",
            crate_root: "x.rs",
            out_dir: ".",
            emit_kind: "metadata",
            sysroot: None,
            rustc_args: StrListView::EMPTY,
            env_pairs: StrListView::EMPTY,
            extern_rlibs: StrListView::EMPTY,
            repack_svh: false,
            check_only: true,
        });
        assert!(matches!(
            dispatch_request(&compile),
            Err(CrabinaryError::Unimplemented(_))
        ));
        let overlay = AdapterRequest::InspectOverlay(InspectOverlayRequest {
            session_id: 1,
            request_id: 1,
            document_generation: 1,
            base: SavedDisk(SnapshotHash::ZERO),
            overlay_hash: SnapshotHash::ZERO,
            document_path: "x.rs",
            document_version: 1,
            document_text: "",
            workspace_root: ".",
            trusted: false,
            rustc_args: StrListView::EMPTY,
            query: OverlayQuery::SyntaxDiagnostics,
        });
        assert!(matches!(
            dispatch_request(&overlay),
            Err(CrabinaryError::Unimplemented(_))
        ));
        let probe = AdapterRequest::ProbeCargoLayout {
            workspace_root: ".",
            cargo_home: None,
            fetch_if_missing: false,
        };
        assert!(matches!(
            dispatch_request(&probe),
            Err(CrabinaryError::Unimplemented(_))
        ));
        let sync = AdapterRequest::SyncOverlay {
            session_id: 1,
            document_generation: 1,
            base: SavedDisk(SnapshotHash::ZERO),
            overlay_hash: SnapshotHash::ZERO,
            document_path: "x.rs",
            document_version: 1,
            document_text: "",
        };
        assert!(matches!(
            dispatch_request(&sync),
            Err(CrabinaryError::Unimplemented(_))
        ));
        let close = AdapterRequest::CloseOverlay {
            session_id: 1,
            document_path: "x.rs",
        };
        assert!(matches!(
            dispatch_request(&close),
            Err(CrabinaryError::Unimplemented(_))
        ));
    }
}
