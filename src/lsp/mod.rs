//! Four-process LSP 3.18 session manager and worker entrypoints (`SPEC.md` 7).

mod external;
#[cfg(test)]
mod json_view;
#[cfg(test)]
pub(crate) use json_view::{Json, parse as parse_json, to_string as json_to_string};
mod lifecycle;
mod protocol;
mod responses;
mod session;
mod workers;
use std::os::unix::process::CommandExt;

use serde::Deserialize;

use crate::error::CrabinaryError;

pub(crate) fn rendered_diagnostic(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Diagnostic<'a> {
        #[serde(rename = "$message_type")]
        kind: &'a str,
        rendered: String,
    }

    let message: Diagnostic<'_> = sonic_rs::from_str(line).ok()?;
    (message.kind == "diagnostic").then_some(message.rendered)
}

/// Minimal JSON-RPC 2.0 envelope header validated at the LSP framing boundary (`SPEC.md` 7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct JsonRpcHeader<'a> {
    /// Protocol version string; must equal `"2.0"`.
    pub jsonrpc: &'a str,
    /// Optional method name carried by requests and notifications.
    pub method: Option<&'a str>,
}

/// Parses and validates a JSON-RPC 2.0 payload header without allocating owned strings.
///
/// # Errors
///
/// Returns [`CrabinaryError::Protocol`] with `-32700` on invalid JSON or `-32600` when
/// `jsonrpc` is not `"2.0"`.
pub fn parse_json_rpc_header(payload: &str) -> Result<JsonRpcHeader<'_>, CrabinaryError> {
    let header: JsonRpcHeader<'_> =
        sonic_rs::from_str(payload).map_err(|err| CrabinaryError::Protocol {
            code: -32_700,
            message: err.to_string(),
        })?;
    if header.jsonrpc != "2.0" {
        return Err(CrabinaryError::Protocol {
            code: -32_600,
            message: format!("expected jsonrpc 2.0, got {:?}", header.jsonrpc),
        });
    }
    Ok(header)
}

/// Isolated child worker role spawned by the LSP session manager (`SPEC.md` 7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkerRole {
    /// Lossless syntax tree, error recovery, and document-symbol worker.
    Syntax,
    /// Workspace semantic worker combining published disk facts with open overlays.
    Semantic,
    /// Trust-gated worker executing approved macros, build scripts, and formatters.
    External,
}

impl WorkerRole {
    /// Parses the CLI role token passed to `--worker <role>`.
    #[must_use]
    pub fn from_cli_arg(arg: &str) -> Option<Self> {
        match arg {
            "syntax" => Some(Self::Syntax),
            "semantic" => Some(Self::Semantic),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

/// Runs the LSP 3.18 session manager reading from standard input and writing to standard output.
///
/// # Errors
///
/// Returns an error on protocol termination without shutdown or failed output.
pub fn run_lsp_stdio() -> Result<(), CrabinaryError> {
    session::run()
}

/// Runs a single isolated LSP worker process in the requested [`WorkerRole`].
///
/// # Errors
///
/// Returns an error if the worker cannot start or its IPC stream fails.
pub fn run_worker(role: WorkerRole) -> Result<(), CrabinaryError> {
    if role == WorkerRole::External {
        return external::run();
    }
    Err(CrabinaryError::io(
        "execute compiler worker",
        workers::command(role)?.exec(),
    ))
}

#[cfg(test)]
mod attacks;
#[cfg(test)]
mod client_cases;
#[cfg(test)]
mod session_cases;
#[cfg(test)]
mod workers_cases;

#[cfg(test)]
mod tests {
    use super::*;

    /// Property: JSON-RPC 2.0 header parsing borrows zero-copy and rejects malformed JSON or wrong versions.
    /// Seam: [`parse_json_rpc_header`] and [`WorkerRole::from_cli_arg`].
    /// Oracle: JSON-RPC 2.0 standard codes (`-32700` parse error, `-32600` invalid request) and `SPEC.md` 7.2.
    /// Fault: accepting non-2.0 frames or crashing the session manager on malformed JSON.
    /// Probe: dropping the `jsonrpc != "2.0"` guard admits `{"jsonrpc":"1.0"}`.
    #[test]
    fn json_rpc_header_borrows_valid_and_rejects_malformed_or_wrong_version() {
        let payload = r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
        let header = parse_json_rpc_header(payload).unwrap();
        assert_eq!(header.method, Some("initialize"));
        assert!(
            payload
                .as_bytes()
                .as_ptr_range()
                .contains(&header.jsonrpc.as_ptr())
        );
        assert!(matches!(
            parse_json_rpc_header(r#"{"jsonrpc":"1.0"}"#),
            Err(CrabinaryError::Protocol { code: -32_600, .. })
        ));
        assert!(matches!(
            parse_json_rpc_header("{not-json"),
            Err(CrabinaryError::Protocol { code: -32_700, .. })
        ));
        assert_eq!(WorkerRole::from_cli_arg("unknown"), None);
    }
}
