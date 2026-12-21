//! Framed IPC client communicating with the `crabinary-rustc-1-100` compiler adapter.

use std::io::{BufReader, BufWriter};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::Duration;

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

use crate::adapter::{
    AdapterDiagnostic, AdapterRequest, AdapterResponse, CompileUnitRequest, CompiledResponse,
    InspectOverlayRequest, UnsavedOverlay, locate_adapter_bin,
};
use crate::error::CrabinaryError;
use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, WireWriter, read_frame, write_frame};

/// Cargo 1.100.1 directory layout resolved by the adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoLayout {
    /// Effective `CARGO_HOME` directory.
    pub cargo_home: String,
    /// Unpacked registry sources directory.
    pub registry_src: String,
    /// Compressed `.crate` cache directory.
    pub registry_cache: String,
    /// Optional vendored sources directory.
    pub vendor_dir: Option<String>,
    /// Target output directory.
    pub target_dir: String,
    /// Effective Cargo config files, including imports, from lowest to highest precedence.
    pub config_files: Vec<String>,
    /// Locally resolved registry and vendor manifests keyed by their exact lockfile identities.
    pub manifests: Vec<crate::adapter::DependencyManifestPath>,
}

/// Overlay inspection result returned by the adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayInspection {
    /// Echoed request identifier.
    pub request_id: u64,
    /// Document generation inspected.
    pub document_generation: u64,
    /// `false` when syntax errors, limits, or missing trust left analysis incomplete.
    pub complete: bool,
    /// Diagnostics attached to the inspected generation.
    pub diagnostics: Vec<AdapterDiagnostic>,
    /// Query-specific binary payload encoded with [`WireWriter`].
    pub payload: Vec<u8>,
}

/// Synchronization acknowledgment returned by `sync_overlay` and `close_overlay`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlaySyncAck {
    /// Echoed session identifier.
    pub session_id: u64,
    /// Synchronized document generation (`0` after close).
    pub document_generation: u64,
}

/// Stateful framed binary IPC client connected to a `crabinary-rustc-1-100 --ipc` child process.
pub struct AdapterClient {
    child: Child,
    stdin: Option<BufWriter<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
    tx_buf: Vec<u8>,
    rx_buf: Vec<u8>,
    finished: bool,
}

impl AdapterClient {
    /// Spawns the configured `crabinary-rustc-1-100` binary in `--ipc` mode.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::BinaryNotFound`] or [`CrabinaryError::Io`] if launching fails.
    pub fn spawn() -> Result<Self, CrabinaryError> {
        let bin = locate_adapter_bin()?;
        Self::spawn_binary(&bin)
    }

    /// Spawns a specific adapter executable path in `--ipc` mode.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] or [`CrabinaryError::AdapterProtocol`] if pipes are unavailable.
    pub fn spawn_binary(bin: &Path) -> Result<Self, CrabinaryError> {
        Self::spawn_with_args(bin, &["--ipc"])
    }

    /// Spawns an adapter binary with explicit CLI arguments (such as `--ipc` or `--worker`).
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] or [`CrabinaryError::AdapterProtocol`] if pipes are unavailable.
    pub fn spawn_with_args(bin: &Path, args: &[&str]) -> Result<Self, CrabinaryError> {
        Self::spawn_command(bin, Command::new(bin).args(args))
    }

    /// Starts a trusted compiler subprocess with an isolated per-unit environment.
    ///
    /// # Errors
    /// Returns an error if the compiler process or either pipe cannot be opened.
    pub fn spawn_with_env(bin: &Path, env: &[(&str, &str)]) -> Result<Self, CrabinaryError> {
        Self::spawn_command(
            bin,
            Command::new(bin).arg("--ipc").envs(env.iter().copied()),
        )
    }

    /// Starts an adapter with explicit arguments and a per-unit environment.
    ///
    /// # Errors
    /// Returns an error if the process or either IPC pipe cannot be opened.
    pub fn spawn_command(bin: &Path, command: &mut Command) -> Result<Self, CrabinaryError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|err| CrabinaryError::io_path("spawn compiler adapter", bin, err))?;

        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CrabinaryError::AdapterProtocol {
                detail: "adapter child process missing stdin pipe".to_owned(),
            });
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CrabinaryError::AdapterProtocol {
                detail: "adapter child process missing stdout pipe".to_owned(),
            });
        };

        Ok(Self {
            child,
            stdin: Some(BufWriter::new(stdin)),
            stdout: BufReader::new(stdout),
            tx_buf: Vec::with_capacity(4096),
            rx_buf: Vec::with_capacity(4096),
            finished: false,
        })
    }

    /// Sends one [`AdapterRequest`] and decodes the [`AdapterResponse`] reusing scratch buffers.
    ///
    /// # Errors
    ///
    /// Returns wire, I/O, or [`CrabinaryError::AdapterProtocol`] / [`CrabinaryError::AdapterFailed`].
    pub fn request(
        &mut self,
        request: &AdapterRequest<'_>,
    ) -> Result<AdapterResponse, CrabinaryError> {
        if self.finished {
            return Err(CrabinaryError::AdapterProtocol {
                detail: "adapter client already shut down".to_owned(),
            });
        }
        {
            let mut writer = WireWriter::clear(&mut self.tx_buf);
            request.encode(&mut writer)?;
        }
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| CrabinaryError::AdapterProtocol {
                detail: "adapter stdin already closed".to_owned(),
            })?;
        write_frame(stdin, &self.tx_buf)?;

        let frame = read_frame(&mut self.stdout, &mut self.rx_buf, DEFAULT_MAX_FRAME_BYTES)?
            .ok_or_else(|| CrabinaryError::AdapterProtocol {
                detail: "adapter closed stdout before sending response".to_owned(),
            })?;
        let mut reader = WireReader::new(frame);
        let response = AdapterResponse::decode(&mut reader)?;
        reader.finish()?;
        Ok(response)
    }

    /// Verifies adapter liveness and echoes `nonce`.
    ///
    /// # Errors
    ///
    /// Returns an error if IPC fails or the echoed nonce does not match.
    pub fn ping(&mut self, nonce: u64) -> Result<u64, CrabinaryError> {
        match self.request(&AdapterRequest::Ping { nonce })? {
            AdapterResponse::Pong { nonce: echoed } if echoed == nonce => Ok(echoed),
            AdapterResponse::Pong { nonce: echoed } => Err(CrabinaryError::AdapterProtocol {
                detail: format!("ping nonce mismatch: expected {nonce}, got {echoed}"),
            }),
            other => Err(unexpected_response("Ping", &other)),
        }
    }

    /// Probes version-specific Cargo 1.100.1 directories for `workspace_root`.
    ///
    /// # Errors
    ///
    /// Returns an error if IPC fails or the adapter returns an error reply.
    pub fn probe_cargo_layout(
        &mut self,
        workspace_root: &str,
        cargo_home: Option<&str>,
        fetch_if_missing: bool,
    ) -> Result<CargoLayout, CrabinaryError> {
        match self.request(&AdapterRequest::ProbeCargoLayout {
            workspace_root,
            cargo_home,
            fetch_if_missing,
        })? {
            AdapterResponse::CargoLayout {
                cargo_home,
                registry_src,
                registry_cache,
                vendor_dir,
                target_dir,
                config_files,
                manifests,
            } => Ok(CargoLayout {
                cargo_home,
                registry_src,
                registry_cache,
                vendor_dir,
                target_dir,
                config_files,
                manifests,
            }),
            other => Err(unexpected_response("ProbeCargoLayout", &other)),
        }
    }

    /// Compiles or checks one saved-disk build unit via the adapter.
    ///
    /// # Errors
    ///
    /// Returns an error if IPC fails or the adapter returns a protocol/execution error.
    pub fn compile_unit(
        &mut self,
        req: &CompileUnitRequest<'_>,
    ) -> Result<CompiledResponse, CrabinaryError> {
        match self.request(&AdapterRequest::CompileUnit(*req))? {
            AdapterResponse::Compiled(compiled) if compiled.unit_id == req.unit_id => Ok(*compiled),
            other => Err(unexpected_response("CompileUnit", &other)),
        }
    }

    #[doc(hidden)]
    #[doc = "Compiles one unit, samples the live adapter, and waits for shutdown."]
    #[doc = "Only watched compilers get a private process group for cancellation."]
    #[doc = "The adapter is reaped before returning `CrabinaryError::Cancelled`."]
    #[doc = "\n# Errors\nReturns cancellation, launch, protocol, sampling or shutdown errors."]
    pub fn compile_cancellable(
        bin: &Path,
        command: &mut Command,
        req: &CompileUnitRequest<'_>,
        cancellation: Option<&AtomicBool>,
        sample: impl FnOnce(&Child) -> Result<Duration, CrabinaryError>,
    ) -> Result<(CompiledResponse, Duration), CrabinaryError> {
        if cancellation.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(CrabinaryError::Cancelled);
        }
        if cancellation.is_some() {
            command.process_group(0);
        }
        let mut client = Self::spawn_command(bin, command)?;
        let pid = Pid::from_child(&client.child);
        let compile = || -> Result<_, CrabinaryError> {
            let compiled = client.compile_unit(req)?;
            let cpu = sample(&client.child)?;
            client.request_shutdown()?;
            Ok((compiled, cpu))
        };
        let result = if let Some(cancelled) = cancellation {
            std::thread::scope(|scope| {
                let (done, stop) = sync_channel::<()>(0);
                let watcher = std::thread::Builder::new()
                    .spawn_scoped(scope, move || watch_cancellation(pid, cancelled, &stop))
                    .map_err(|err| CrabinaryError::io("watch compiler cancellation", err))?;
                let result = compile().and_then(|response| {
                    wait_for_unreaped_exit(pid)?;
                    Ok(response)
                });
                drop(done);
                watcher
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                result
            })?
        } else {
            compile()?
        };
        client.wait_for_shutdown()?;
        Ok(result)
    }

    /// Synchronizes an unsaved editor overlay document into the worker.
    ///
    /// # Errors
    ///
    /// Returns an error if IPC fails or the adapter rejects the sync.
    pub fn sync_overlay(
        &mut self,
        overlay: &UnsavedOverlay,
    ) -> Result<OverlaySyncAck, CrabinaryError> {
        let document_path =
            overlay
                .path()
                .to_str()
                .ok_or_else(|| CrabinaryError::InvalidInput {
                    context: "AdapterClient::sync_overlay",
                    detail: "overlay document path is not valid UTF-8".to_owned(),
                })?;
        match self.request(&AdapterRequest::SyncOverlay {
            session_id: overlay.session_id(),
            document_generation: overlay.document_generation(),
            base: overlay.base(),
            overlay_hash: overlay.overlay_hash(),
            document_path,
            document_version: overlay.version(),
            document_text: overlay.text(),
        })? {
            AdapterResponse::OverlaySynced {
                session_id,
                document_generation,
            } => Ok(OverlaySyncAck {
                session_id,
                document_generation,
            }),
            other => Err(unexpected_response("SyncOverlay", &other)),
        }
    }

    /// Evicts a closed document overlay from the worker, restoring saved-disk visibility.
    ///
    /// # Errors
    ///
    /// Returns an error if IPC fails or the adapter rejects the close request.
    pub fn close_overlay(
        &mut self,
        session_id: u64,
        document_path: &str,
    ) -> Result<OverlaySyncAck, CrabinaryError> {
        match self.request(&AdapterRequest::CloseOverlay {
            session_id,
            document_path,
        })? {
            AdapterResponse::OverlaySynced {
                session_id,
                document_generation,
            } => Ok(OverlaySyncAck {
                session_id,
                document_generation,
            }),
            other => Err(unexpected_response("CloseOverlay", &other)),
        }
    }

    /// Dispatches an editor inspection query against a synced or inline overlay document.
    ///
    /// # Errors
    ///
    /// Returns an error if IPC fails or the adapter returns an error reply.
    pub fn inspect_overlay(
        &mut self,
        req: &InspectOverlayRequest<'_>,
    ) -> Result<OverlayInspection, CrabinaryError> {
        match self.request(&AdapterRequest::InspectOverlay(*req))? {
            AdapterResponse::OverlayResult {
                request_id,
                document_generation,
                complete,
                diagnostics,
                payload,
            } if request_id == req.request_id && document_generation == req.document_generation => {
                Ok(OverlayInspection {
                    request_id,
                    document_generation,
                    complete,
                    diagnostics,
                    payload,
                })
            }
            other => Err(unexpected_response("InspectOverlay", &other)),
        }
    }

    /// Requests a clean shutdown and waits for the adapter process to exit.
    ///
    /// # Errors
    ///
    /// Returns an error if shutdown communication fails or the adapter exits non-zero.
    pub fn shutdown(mut self) -> Result<(), CrabinaryError> {
        self.request_shutdown()?;
        self.wait_for_shutdown()
    }

    fn request_shutdown(&mut self) -> Result<(), CrabinaryError> {
        let reply = self.request(&AdapterRequest::Shutdown)?;
        match reply {
            AdapterResponse::Pong { .. } => {}
            other => return Err(unexpected_response("Shutdown", &other)),
        }
        self.stdin.take();
        Ok(())
    }

    fn wait_for_shutdown(mut self) -> Result<(), CrabinaryError> {
        self.finished = true;
        let status = self
            .child
            .wait()
            .map_err(|err| CrabinaryError::io("wait for compiler adapter", err))?;
        if status.success() {
            Ok(())
        } else {
            Err(CrabinaryError::AdapterFailed {
                status: status.code(),
                detail: "compiler adapter exited non-zero after shutdown".to_owned(),
            })
        }
    }
}

impl Drop for AdapterClient {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.stdin.take();
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn watch_cancellation(
    pid: Pid,
    cancelled: &AtomicBool,
    stop: &Receiver<()>,
) -> Result<(), CrabinaryError> {
    while !cancelled.load(Ordering::Acquire) {
        if !matches!(
            stop.recv_timeout(Duration::from_millis(5)),
            Err(RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
    }
    kill_process_group(pid, Signal::KILL)
        .map_err(|err| CrabinaryError::io("kill compiler process group", err.into()))?;
    Err(CrabinaryError::Cancelled)
}

fn wait_for_unreaped_exit(pid: Pid) -> Result<(), CrabinaryError> {
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(_) => return Ok(()),
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(CrabinaryError::io("await compiler shutdown", err.into())),
        }
    }
}

fn unexpected_response(op: &'static str, response: &AdapterResponse) -> CrabinaryError {
    match response {
        AdapterResponse::Error { code, message } => CrabinaryError::AdapterFailed {
            status: Some(i32::from(*code)),
            detail: message.clone(),
        },
        _ => CrabinaryError::AdapterProtocol {
            detail: format!("unexpected adapter response for {op}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::adapter::{
        CodegenPath, ConfigId, DevPolicyVersion, OverlayQuery, PassMask, SavedDisk, SnapshotHash,
        UnitId,
    };
    use crate::wire::StrListView;

    #[test]
    fn unexpected_response_maps_adapter_error_and_protocol_mismatch() {
        let err_resp = AdapterResponse::Error {
            code: 42,
            message: "bad flag".to_owned(),
        };
        assert!(matches!(
            unexpected_response("CompileUnit", &err_resp),
            CrabinaryError::AdapterFailed {
                status: Some(42),
                ..
            }
        ));

        let wrong = AdapterResponse::Pong { nonce: 1 };
        assert!(matches!(
            unexpected_response("CompileUnit", &wrong),
            CrabinaryError::AdapterProtocol { .. }
        ));
    }

    #[test]
    fn spawn_binary_reports_io_error_for_missing_executable() {
        let missing = Path::new("/nonexistent-crabinary-path/crabinary-rustc-1-100");
        assert!(matches!(
            AdapterClient::spawn_binary(missing),
            Err(CrabinaryError::Io { .. })
        ));
    }

    #[test]
    fn client_ipc_round_trip_exercises_all_commands() {
        let bin = super::super::worker_tests::adapter_binary();

        let temp_dir =
            std::env::temp_dir().join(format!("crabinary-client-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        let ws = temp_dir.join("ws");
        let out_dir = temp_dir.join("out");
        let cargo_home = temp_dir.join("cargo_home");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        fs::create_dir_all(&cargo_home).unwrap();

        let src = ws.join("src/lib.rs");
        fs::write(&src, "pub fn add_one(x: u32) -> u32 { x + 1 }\n").unwrap();
        fs::write(
            ws.join("Cargo.toml"),
            "[package]\nname = \"client_demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();

        let mut client = AdapterClient::spawn_binary(bin).unwrap();
        client.ping(99).unwrap();

        let layout = client
            .probe_cargo_layout(
                &ws.display().to_string(),
                Some(&cargo_home.display().to_string()),
                false,
            )
            .unwrap();
        assert_eq!(Path::new(&layout.cargo_home), cargo_home);

        let mut args_buf = Vec::new();
        {
            let mut w = WireWriter::new(&mut args_buf);
            w.write_str("--edition=2024").unwrap();
            w.write_str("--crate-type=rlib").unwrap();
        }
        let rustc_args = StrListView::from_raw(2, &args_buf).unwrap();
        let empty = StrListView::from_raw(0, &[]).unwrap();

        let compiled = client
            .compile_unit(&CompileUnitRequest {
                unit_id: UnitId(SnapshotHash::from_bytes([1_u8; 32])),
                config_id: ConfigId(SnapshotHash::from_bytes([2_u8; 32])),
                snapshot: SavedDisk(SnapshotHash::from_bytes([3_u8; 32])),
                codegen_path: CodegenPath::DevPolicy {
                    version: DevPolicyVersion(1),
                    passes: PassMask::ALL,
                },
                crate_name: "client_demo",
                crate_root: &src.display().to_string(),
                out_dir: &out_dir.display().to_string(),
                emit_kind: "metadata",
                sysroot: None,
                rustc_args,
                env_pairs: empty,
                extern_rlibs: empty,
                repack_svh: None,
                dev_queries: None,
                check_only: false,
            })
            .unwrap();
        assert!(compiled.success, "stderr: {}", compiled.stderr);

        let overlay = UnsavedOverlay::new(
            SavedDisk(SnapshotHash::from_bytes([1_u8; 32])),
            5,
            1,
            PathBuf::from("src/lib.rs"),
            1,
            "pub fn add_one(x: u32) -> u32 { x + 2 }\n".to_owned(),
        );
        let ack = client.sync_overlay(&overlay).unwrap();
        assert_eq!(ack.session_id, 5);
        let inspect = client
            .inspect_overlay(&InspectOverlayRequest {
                session_id: 5,
                request_id: 77,
                document_generation: 1,
                base: overlay.base(),
                overlay_hash: overlay.overlay_hash(),
                document_path: "src/lib.rs",
                document_version: 1,
                document_text: overlay.text(),
                workspace_root: &ws.display().to_string(),
                trusted: true,
                rustc_args,
                query: OverlayQuery::DocumentSymbols,
            })
            .unwrap();
        assert!(inspect.complete);
        let close = client.close_overlay(5, "src/lib.rs").unwrap();
        assert_eq!(close.document_generation, 0);

        client.shutdown().unwrap();
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
