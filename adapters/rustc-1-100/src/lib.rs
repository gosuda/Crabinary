//! Version-pinned compiler and Cargo layout adapter for `rustc` 1.100.1.

#![feature(rustc_private)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_ast_pretty;
extern crate rustc_attr_ir;
extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_index;
extern crate rustc_interface;
extern crate rustc_lexer;
extern crate rustc_metadata;
extern crate rustc_middle;
extern crate rustc_parse;
extern crate rustc_session;
extern crate rustc_span;
extern crate rustc_structures;
extern crate rustc_trait_selection;

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::fd::BorrowedFd;
use std::process::ExitCode;

use crabinary_engine::adapter::{AdapterRequest, AdapterResponse};
use crabinary_engine::error::CrabinaryError;
use crabinary_engine::wire::{
    DEFAULT_MAX_FRAME_BYTES, WireReader, WireWriter, read_frame, write_frame,
};

pub mod cargo_layout;
pub mod compile;
pub mod mir_passes;
mod options;
mod outputs;
pub mod overlay;
pub mod svh;

/// Sysroot recorded at build time from the `rustc` 1.100.1 toolchain.
pub const DEFAULT_SYSROOT: &str = env!("CRABINARY_DEFAULT_SYSROOT");

/// Worker role limiting which IPC requests an adapter process accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterWorkerMode {
    /// Full compiler + Cargo + overlay IPC worker (`--ipc`).
    Full,
    /// Dedicated LSP syntax worker (`--worker syntax`).
    Syntax,
    /// Dedicated LSP semantic worker (`--worker semantic`).
    Semantic,
}

type RedirectStderr = fn(BorrowedFd<'_>) -> io::Result<()>;

/// Stateful session context held by long-lived `--ipc` and `--worker` adapter loops.
#[derive(Default)]
pub struct AdapterSession {
    overlay_state: overlay::OverlaySessionState,
    redirect_stderr: Option<RedirectStderr>,
}

impl AdapterSession {
    /// Creates an empty adapter session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Dispatches one decoded [`AdapterRequest`] against this session under `mode`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError`] on invalid inputs, protocol mismatches, or I/O failures.
    pub fn dispatch_in_mode(
        &mut self,
        request: &AdapterRequest<'_>,
        mode: AdapterWorkerMode,
    ) -> Result<AdapterResponse, CrabinaryError> {
        match (mode, request) {
            (
                AdapterWorkerMode::Syntax,
                AdapterRequest::CompileUnit(_) | AdapterRequest::ProbeCargoLayout { .. },
            )
            | (
                AdapterWorkerMode::Semantic,
                AdapterRequest::CompileUnit(_) | AdapterRequest::ProbeCargoLayout { .. },
            ) => {
                return Err(CrabinaryError::InvalidInput {
                    context: "adapter::dispatch_in_mode",
                    detail: "request kind is not permitted for dedicated LSP worker".to_owned(),
                });
            }
            (AdapterWorkerMode::Syntax, AdapterRequest::InspectOverlay(req))
                if !overlay::is_syntax_only_query(&req.query) =>
            {
                return Err(CrabinaryError::InvalidInput {
                    context: "adapter::dispatch_in_mode",
                    detail: "semantic query dispatched to syntax worker".to_owned(),
                });
            }
            _ => {}
        }

        match request {
            AdapterRequest::Ping { nonce } => Ok(AdapterResponse::Pong { nonce: *nonce }),
            AdapterRequest::Shutdown => Ok(AdapterResponse::Pong { nonce: 0 }),
            AdapterRequest::ProbeCargoLayout {
                workspace_root,
                cargo_home,
                fetch_if_missing,
            } => cargo_layout::probe_cargo_layout(workspace_root, *cargo_home, *fetch_if_missing),
            AdapterRequest::CompileUnit(req) => {
                compile::compile_with_stderr(req, self.redirect_stderr)
            }
            AdapterRequest::SyncOverlay {
                session_id,
                document_generation,
                base: _,
                overlay_hash,
                document_path,
                document_version,
                document_text,
            } => self.overlay_state.sync_overlay(
                *session_id,
                (*document_generation, *document_version),
                *overlay_hash,
                document_path,
                document_text,
            ),
            AdapterRequest::CloseOverlay {
                session_id,
                document_path,
            } => self.overlay_state.close_overlay(*session_id, document_path),
            AdapterRequest::InspectOverlay(req) => self.overlay_state.inspect_overlay(req),
        }
    }
}

/// Executes a closure through `rustc_driver`'s exit-code panic catcher to prove linking.
pub fn run_under_driver_guard<F>(action: F) -> ExitCode
where
    F: FnOnce() + std::panic::UnwindSafe,
{
    rustc_driver::catch_with_exit_code(action)
}

/// Dispatches a single decoded binary IPC request against a fresh [`AdapterSession`].
///
/// # Errors
///
/// Returns [`CrabinaryError`] when the request fails validation or execution.
pub fn dispatch_request(request: &AdapterRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
    let mut session = AdapterSession::new();
    session.dispatch_in_mode(request, AdapterWorkerMode::Full)
}

/// Runs the framed binary IPC worker loop over `input` and `output` until `Shutdown` or EOF.
///
/// # Errors
///
/// Returns [`CrabinaryError`] on stream framing I/O failures.
pub fn run_ipc_loop<R: Read, W: Write>(
    input: R,
    output: W,
    mode: AdapterWorkerMode,
) -> Result<(), CrabinaryError> {
    run_session(input, output, mode, AdapterSession::new())
}

/// Runs the private full worker with a descriptor redirect supplied by the executable.
/// The redirect must replace stderr with the borrowed descriptor for the serialized
/// compiler's early diagnostics, and again with the saved descriptor on restoration.
///
/// # Errors
///
/// Returns [`CrabinaryError`] on stream framing I/O failures.
pub fn run_compiler_worker(
    input: impl Read,
    output: impl Write,
    redirect_stderr: fn(BorrowedFd<'_>) -> io::Result<()>,
) -> Result<(), CrabinaryError> {
    mir_passes::observe::init()?;
    let session = AdapterSession {
        redirect_stderr: Some(redirect_stderr),
        ..AdapterSession::new()
    };
    run_session(input, output, AdapterWorkerMode::Full, session)
}

fn run_session(
    input: impl Read,
    output: impl Write,
    mode: AdapterWorkerMode,
    mut session: AdapterSession,
) -> Result<(), CrabinaryError> {
    let mut reader = BufReader::new(input);
    let mut writer = BufWriter::new(output);
    let mut rx_buf = Vec::with_capacity(4096);
    let mut tx_buf = Vec::with_capacity(4096);

    while let Some(frame) = read_frame(&mut reader, &mut rx_buf, DEFAULT_MAX_FRAME_BYTES)? {
        let mut wire_reader = WireReader::new(frame);
        let req_res = AdapterRequest::decode(&mut wire_reader).and_then(|req| {
            wire_reader.finish()?;
            Ok(req)
        });

        let (is_shutdown, response) = match req_res {
            Ok(req) => {
                let shutdown = matches!(req, AdapterRequest::Shutdown);
                let resp = match session.dispatch_in_mode(&req, mode) {
                    Ok(ok) => ok,
                    Err(err) => AdapterResponse::Error {
                        code: 1,
                        message: err.to_string(),
                    },
                };
                (shutdown, resp)
            }
            Err(err) => (
                false,
                AdapterResponse::Error {
                    code: 2,
                    message: err.to_string(),
                },
            ),
        };

        {
            let mut wire_writer = WireWriter::clear(&mut tx_buf);
            response.encode(&mut wire_writer)?;
        }
        write_frame(&mut writer, &tx_buf)?;
        if is_shutdown {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crabinary_engine::adapter::{
        ConfigId, InspectOverlayRequest, OverlayQuery, SavedDisk, SnapshotHash, UnitId,
    };
    use crabinary_engine::wire::StrListView;

    use super::*;

    pub(crate) static TEST_COMPILER_LOCK: Mutex<()> = Mutex::new(());
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

    pub(crate) fn str_list_view<'a>(items: &[&str], buf: &'a mut Vec<u8>) -> StrListView<'a> {
        buf.clear();
        {
            let mut w = WireWriter::new(buf);
            for item in items {
                w.write_str(item).unwrap();
            }
        }
        StrListView::from_raw(u32::try_from(items.len()).unwrap(), buf).unwrap()
    }

    pub(crate) fn empty_str_list() -> StrListView<'static> {
        StrListView::from_raw(0, &[]).unwrap()
    }

    pub(crate) fn unit_id(n: u8) -> UnitId {
        UnitId(SnapshotHash::from_bytes([n; 32]))
    }

    pub(crate) fn config_id(n: u8) -> ConfigId {
        ConfigId(SnapshotHash::from_bytes([n; 32]))
    }

    pub(crate) fn saved_disk(n: u8) -> SavedDisk {
        SavedDisk(SnapshotHash::from_bytes([n; 32]))
    }

    pub(crate) struct TempTestDir {
        path: PathBuf,
    }

    impl TempTestDir {
        pub(crate) fn new(prefix: &str) -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "crabinary-1-100-{prefix}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create test temp dir");
            Self { path: dir }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        pub(crate) fn write(&self, rel: &str, contents: &str) -> PathBuf {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(&full, contents).expect("write test file");
            full
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn sysroot_is_embedded_and_driver_links() {
        assert!(
            std::path::Path::new(DEFAULT_SYSROOT)
                .join("lib/rustlib")
                .is_dir()
        );
        assert_eq!(run_under_driver_guard(|| {}), ExitCode::SUCCESS);
    }

    #[test]
    fn ping_and_shutdown_round_trip() {
        for nonce in [0, 42, u64::MAX] {
            let pong = dispatch_request(&AdapterRequest::Ping { nonce }).unwrap();
            assert_eq!(pong, AdapterResponse::Pong { nonce });
        }
        let ack = dispatch_request(&AdapterRequest::Shutdown).unwrap();
        assert_eq!(ack, AdapterResponse::Pong { nonce: 0 });
    }

    #[test]
    fn worker_mode_rejects_disallowed_requests_in_ipc_loop() {
        let mut req_buf = Vec::new();
        {
            let mut w = WireWriter::clear(&mut req_buf);
            let inspect = InspectOverlayRequest {
                request_id: 7,
                session_id: 1,
                document_generation: 1,
                base: saved_disk(1),
                overlay_hash: SnapshotHash::from_bytes([2_u8; 32]),
                workspace_root: "",
                document_path: "src/lib.rs",
                document_version: 1,
                document_text: "pub fn x() -> u32 { 1 }",
                trusted: true,
                rustc_args: empty_str_list(),
                query: OverlayQuery::SemanticDiagnostics,
            };
            AdapterRequest::InspectOverlay(inspect)
                .encode(&mut w)
                .unwrap();
        }
        {
            let mut w = WireWriter::new(&mut req_buf);
            AdapterRequest::Shutdown.encode(&mut w).unwrap();
        }

        let mut frame_stream = Vec::new();
        let mut reader = Cursor::new(&req_buf);
        let mut tmp = Vec::new();
        while reader.position() < req_buf.len() as u64 {
            let pos = usize::try_from(reader.position()).unwrap();
            let mut wire = crabinary_engine::wire::WireReader::new(&req_buf[pos..]);
            let req = AdapterRequest::decode(&mut wire).unwrap();
            let used = req_buf.len() - pos - wire.remaining_len();
            reader.set_position((pos + used) as u64);
            tmp.clear();
            let mut w = WireWriter::clear(&mut tmp);
            req.encode(&mut w).unwrap();
            write_frame(&mut frame_stream, &tmp).unwrap();
        }

        let mut out_stream = Vec::new();
        run_ipc_loop(
            Cursor::new(frame_stream),
            &mut out_stream,
            AdapterWorkerMode::Syntax,
        )
        .unwrap();

        let mut out_cursor = Cursor::new(out_stream);
        let mut rx = Vec::new();
        assert!(
            read_frame(&mut out_cursor, &mut rx, DEFAULT_MAX_FRAME_BYTES)
                .unwrap()
                .is_some()
        );
        let first = AdapterResponse::decode(&mut WireReader::new(&rx)).unwrap();
        assert!(matches!(first, AdapterResponse::Error { code: 1, .. }));

        assert!(
            read_frame(&mut out_cursor, &mut rx, DEFAULT_MAX_FRAME_BYTES)
                .unwrap()
                .is_some()
        );
        let second = AdapterResponse::decode(&mut WireReader::new(&rx)).unwrap();
        assert_eq!(second, AdapterResponse::Pong { nonce: 0 });
    }
}
