//! Compiler role loading and execution.

mod abi;

#[cfg(unix)]
pub mod loader;
#[cfg(not(unix))]
#[path = "role/loader_unsupported.rs"]
pub mod loader;

use std::ffi::{OsStr, OsString, c_int, c_void};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use abi::{CallbackTable, Reply};
use loader::Adapter;
use receipt::candidate::{CandidateView, decode_candidate};
use receipt::lane::{GenerationLane, LaneReason};

const EMPTY_REASON: &str = "crab: EffectFailed: empty forced lane reason: rebuild the workspace";
const INVALID_FORCE_LANE: &str =
    "crab: EffectFailed: invalid CRABINARY_FORCE_LANE: set ProductCode or ReferenceCode";
const UNFORCED_CANDIDATE_FD: &str =
    "crab: EffectFailed: unforced CRABINARY_CANDIDATE_FD: unset CRABINARY_CANDIDATE_FD";

type Launch = (u8, Option<Vec<CandidateView>>);

#[derive(Debug, PartialEq, Eq)]
enum LaunchPlan {
    Unforced(u8),
    ForcedReference,
    ForcedCandidate(u8, GenerationLane),
}

extern "C" fn verify(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn generate(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn read_instance(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn publish_instance(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn report_miss(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

fn forced_reference_lane() -> Result<GenerationLane, &'static str> {
    let reason = LaneReason::new("forced").ok_or(EMPTY_REASON)?;
    Ok(GenerationLane::ReferenceCode {
        reason,
        capability: None,
    })
}

fn classify_forced_lane(lane: &OsStr, candidate: bool) -> Result<LaunchPlan, &'static str> {
    match lane.to_str() {
        Some("ProductCode") => {
            let forced = GenerationLane::ProductCode;
            Ok(LaunchPlan::ForcedCandidate(0, forced))
        }
        Some("ReferenceCode") if candidate => {
            let forced = forced_reference_lane()?;
            Ok(LaunchPlan::ForcedCandidate(1, forced))
        }
        Some("ReferenceCode") => Ok(LaunchPlan::ForcedReference),
        _ => Err(INVALID_FORCE_LANE),
    }
}

fn classify_launch(
    force_lane: Option<&OsStr>,
    candidate_fd: Option<&OsStr>,
    restart: Option<&OsStr>,
) -> Result<LaunchPlan, &'static str> {
    if let Some(lane) = force_lane {
        return classify_forced_lane(lane, candidate_fd.is_some());
    }
    if candidate_fd.is_some() {
        return Err(UNFORCED_CANDIDATE_FD);
    }
    let lane = u8::from(restart.is_some_and(|value| !value.is_empty()));
    Ok(LaunchPlan::Unforced(lane))
}

fn report_launch_error(diagnostic: &str) -> u8 {
    eprintln!("{diagnostic}");
    101
}

fn decode_forced(lane: u8, forced: &GenerationLane) -> Result<Launch, u8> {
    match decode_candidate(forced) {
        Ok(views) => Ok((lane, Some(views))),
        Err(error) => {
            eprintln!("crab: EffectFailed: {error}: supply a valid candidate record on stdin");
            Err(101)
        }
    }
}

fn prepare_launch() -> Result<Launch, u8> {
    let force_lane = std::env::var_os("CRABINARY_FORCE_LANE");
    let candidate_fd = std::env::var_os("CRABINARY_CANDIDATE_FD");
    let restart = std::env::var_os("CRABINARY_RESTART");
    let classified = classify_launch(
        force_lane.as_deref(),
        candidate_fd.as_deref(),
        restart.as_deref(),
    );
    let plan = classified.map_err(report_launch_error)?;
    match plan {
        LaunchPlan::Unforced(lane) => Ok((lane, None)),
        LaunchPlan::ForcedReference => Ok((1, None)),
        LaunchPlan::ForcedCandidate(lane, forced) => decode_forced(lane, &forced),
    }
}

fn pin_rustc() -> Option<PathBuf> {
    Some(platform::artifact::toolchain_executable(
        &platform::host::pin_in(platform::host::rustup_home()?),
        "rustc",
    ))
}

fn version_text() -> Option<String> {
    let output = std::process::Command::new(pin_rustc()?)
        .arg("-vV")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn request_policy() -> Option<String> {
    match std::env::var("CRABINARY_REQUEST_POLICY") {
        Ok(value) if !value.is_empty() => Some(value),
        _ => {
            let authority = platform::fs::authority_directory();
            crate::policy::compute(authority.as_deref(), &[]).ok()
        }
    }
}

fn print_version() -> Option<u8> {
    let text = version_text()?;
    let policy = request_policy()?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes()).ok()?;
    if !text.ends_with('\n') {
        stdout.write_all(b"\n").ok()?;
    }
    writeln!(stdout, "crabinary-policy: {policy}").ok()?;
    stdout.flush().ok()?;
    Some(0)
}

fn version_status(args: &[OsString]) -> Option<u8> {
    if args.len() == 1 && args[0].as_os_str() == OsStr::new("-vV") {
        return print_version();
    }
    None
}

fn needs_reexec() -> bool {
    let has_reexec = std::env::var_os("CRABINARY_TLS_REEXEC").as_deref() == Some(OsStr::new("1"));
    platform::process::glibc_optional_static_tls_reexec_required() && !has_reexec
}

fn reexec(args: &[OsString]) -> u8 {
    let Ok(exe) = platform::process::current_executable() else {
        return 101;
    };
    let mut command = std::process::Command::new(&exe);
    command.args(args).env("CRABINARY_TLS_REEXEC", "1");
    platform::process::configure_glibc_optional_static_tls(&mut command);
    let status = command.status();
    match status {
        Ok(status) => match status.code() {
            Some(code) => u8::try_from(code).unwrap_or(101),
            None => 101,
        },
        Err(_) => 101,
    }
}

fn load_adapter() -> Result<Adapter, u8> {
    let loaded = if let Some(copy) = std::env::var_os("CRABINARY_ADAPTER_COPY") {
        Adapter::load_copy(Path::new(&copy))
    } else {
        let store_root = platform::fs::store_directory();
        Adapter::load(store_root.as_deref())
    };
    match loaded {
        Ok(adapter) => Ok(adapter),
        Err(error) => {
            eprintln!("{}", error.diagnostic());
            Err(101)
        }
    }
}

fn invocation_args(args: &[OsString]) -> Vec<OsString> {
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(
        platform::process::current_executable()
            .ok()
            .and_then(|path| path.file_name().map(OsStr::to_os_string))
            .unwrap_or_default(),
    );
    full_args.extend(args.iter().cloned());
    full_args
}

/// Runs the compiler role for `args` and returns its exit status.
pub fn run(args: &[OsString]) -> u8 {
    if let Some(status) = version_status(args) {
        return status;
    }
    if needs_reexec() {
        return reexec(args);
    }
    if crate::GENERATOR_VERSION.is_empty() {
        eprintln!("crab: EffectFailed: empty generator stage version: rebuild the workspace");
        return 101;
    }
    let (lane, mut candidate_views) = match prepare_launch() {
        Ok(launch) => launch,
        Err(status) => return status,
    };
    let adapter = match load_adapter() {
        Ok(adapter) => adapter,
        Err(status) => return status,
    };
    let table = CallbackTable {
        state: std::ptr::addr_of_mut!(candidate_views).cast(),
        verify,
        generate,
        read_instance,
        publish_instance,
        report_miss,
    };
    let report_fd = std::env::var("CRABINARY_REPORT_FD")
        .ok()
        .and_then(|value| value.parse::<c_int>().ok())
        .unwrap_or(-1);
    let full_args = invocation_args(args);
    let code = adapter.invoke(&full_args, lane, &table, report_fd);
    u8::try_from(code).unwrap_or(101)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use receipt::lane::GenerationLane;

    use super::{
        INVALID_FORCE_LANE, LaunchPlan, UNFORCED_CANDIDATE_FD, classify_launch,
        forced_reference_lane,
    };

    #[test]
    fn unforced_launches_select_product_or_restart_reference_lane() {
        check_unforced_launches_select_product_or_restart_reference_lane();
    }

    fn check_unforced_launches_select_product_or_restart_reference_lane() {
        let empty = OsStr::new("");
        let missed = OsStr::new("generate.core");
        let plain = classify_launch(None, None, None);
        assert_eq!(plain, Ok(LaunchPlan::Unforced(0)));
        let blank_restart = classify_launch(None, None, Some(empty));
        assert_eq!(blank_restart, Ok(LaunchPlan::Unforced(0)));
        let active_restart = classify_launch(None, None, Some(missed));
        assert_eq!(active_restart, Ok(LaunchPlan::Unforced(1)));
    }

    #[test]
    fn unforced_launches_reject_a_candidate_descriptor() {
        check_unforced_launches_reject_a_candidate_descriptor();
    }

    fn check_unforced_launches_reject_a_candidate_descriptor() {
        let fd = OsStr::new("0");
        let rejected = classify_launch(None, Some(fd), None);
        assert_eq!(rejected, Err(UNFORCED_CANDIDATE_FD));
    }

    #[test]
    fn forced_launches_classify_known_lanes_and_descriptors() {
        check_forced_launches_classify_known_lanes_and_descriptors();
    }

    fn check_forced_launches_classify_known_lanes_and_descriptors() {
        let fd = OsStr::new("0");
        let product = OsStr::new("ProductCode");
        let reference = OsStr::new("ReferenceCode");
        let product_plan = LaunchPlan::ForcedCandidate(0, GenerationLane::ProductCode);
        let reference_plan = LaunchPlan::ForcedCandidate(1, forced_reference_lane().unwrap());
        assert_eq!(classify_launch(Some(product), None, None), Ok(product_plan));
        let without_fd = classify_launch(Some(reference), None, None);
        assert_eq!(without_fd, Ok(LaunchPlan::ForcedReference));
        let with_fd = classify_launch(Some(reference), Some(fd), None);
        assert_eq!(with_fd, Ok(reference_plan));
        let empty_lane = classify_launch(Some(OsStr::new("")), None, None);
        assert_eq!(empty_lane, Err(INVALID_FORCE_LANE));
        let unknown_lane = classify_launch(Some(OsStr::new("bad")), None, None);
        assert_eq!(unknown_lane, Err(INVALID_FORCE_LANE));
    }
}
