//! `gate fault <case-slug> [<state>]`: applies one planted fault to a disposable copy and
//! requires the named row of `scripts/check` to reject it (S0 task 26).

mod defect;
mod inventory;
mod repo;
mod trial;

use std::path::Path;

use crate::failure::Failure;
use defect::Edit;
use defect::Edit::{After, Append, Budget, Create, Llvm, Pending, RemoveDir, Replace};

/// One acceptance case of "Build cost and CI".
struct Case {
    slug: &'static str,
    /// The first delivery stage that runs the case.
    since: u8,
    /// The expected rejecting row. The rows before it run too and must pass.
    row: &'static str,
    status: i32,
    /// The expected cause line, or `None` when the row decides it.
    cause: Option<&'static str>,
    /// Texts that the output must hold. `{line}` is the line of the first edit.
    findings: &'static [&'static str],
    edits: &'static [Edit],
    /// The defect changes a manifest, so `Cargo.lock` is regenerated.
    relock: bool,
}

const fn case(
    slug: &'static str,
    since: u8,
    row: &'static str,
    findings: &'static [&'static str],
    edits: &'static [Edit],
) -> Case {
    Case {
        slug,
        since,
        row,
        status: 1,
        cause: Some("failed"),
        findings,
        edits,
        relock: false,
    }
}

const PROBE_LIB: &str = "crates/receipt/src/lib.rs";
const CRABINARY: &str = "crates/crabinary/Cargo.toml";

const CASES: &[Case] = &[
    Case {
        relock: true,
        ..case(
            "adapter-stays-alone",
            1,
            "manifests",
            &["crates/crabinary/Cargo.toml:{line}:", "`reference_1_100`"],
            &[After(
                CRABINARY,
                "[dependencies]",
                "reference_1_100 = { path = \"../reference_1_100\" }",
            )],
        )
    },
    case(
        "bootstrap-stays-scoped",
        0,
        "manifests",
        &["scripts/check:{line}: RUSTC_BOOTSTRAP scope"],
        &[After("scripts/check", "set -u", "export RUSTC_BOOTSTRAP=1")],
    ),
    case(
        "exceptions-are-complete",
        0,
        "floor",
        &["ignore: crates/receipt/src/lib.rs:"],
        &[Append(
            PROBE_LIB,
            "\n#[cfg(test)]\nmod fault_probe {\n    #[test]\n    #[ignore]\n    \
             fn fault_probe_ignored() {\n        ignored();\n    }\n\n    fn ignored() {}\n}\n",
        )],
    ),
    case(
        "format-is-checked",
        0,
        "format",
        &["Diff in", "crates/receipt/src/lib.rs"],
        &[Append(
            PROBE_LIB,
            "\n/// Probe.\npub fn fault_probe_format() {\n        let _probe = 1;\n}\n",
        )],
    ),
    case(
        "lockfile-is-binding",
        0,
        "gate-build",
        &[
            "cannot update the lock file",
            "because --locked was passed to prevent this",
        ],
        &[Edit::Bump("receipt")],
    ),
    case(
        "lints-are-errors",
        0,
        "lint",
        &[
            "unused variable: `fault_probe_unused`",
            "crates/receipt/src/lib.rs:",
        ],
        &[Append(
            PROBE_LIB,
            "\n#[cfg(test)]\nmod fault_probe {\n    #[test]\n    fn fault_probe_lint() {\n        unused();\n    }\n\n    fn unused() {\n        let fault_probe_unused = 1;\n    }\n}\n",
        )],
    ),
    case(
        "sloplint-decides",
        0,
        "sloplint",
        &["slop/echo-comment", "sloplint skipped"],
        &[
            Append(PROBE_LIB, "\n/// Fault probe.\npub fn fault_probe() {}\n"),
            Create("crates/receipt/fault_probe.js", b"\xff\xfe\x00bad"),
        ],
    ),
    case(
        "tests-decide",
        0,
        "test",
        &["fault_probe_inverted", "fault_probe_wrong_doctest"],
        &[Append(
            PROBE_LIB,
            "\n/// Probe.\n///\n/// ```\n/// assert_eq!(1 + 1, 3);\n/// ```\n\
             pub fn fault_probe_wrong_doctest() {}\n\n#[cfg(test)]\nmod fault_probe {\n    \
             #[test]\n    fn fault_probe_inverted() {\n        inverted();\n    }\n\n    \
             fn inverted() {\n        assert_eq!(1 + 1, 3);\n    }\n}\n",
        )],
    ),
    Case {
        relock: true,
        ..case(
            "driver-stays-confined",
            1,
            "manifests",
            &["crates/crabinary/Cargo.toml:{line}: rustc_* confinement"],
            &[After(
                CRABINARY,
                "[dependencies]",
                "rustc_driver = { package = \"reference_1_100\", path = \"../reference_1_100\" }",
            )],
        )
    },
    case(
        "models-decide",
        1,
        "models",
        &[],
        &[Pending(
            "the invariant to negate is in the S1 models, which no task has written",
        )],
    ),
    case(
        "checker-is-the-pinned-one",
        1,
        "models",
        &[],
        &[Pending(
            "the checksum step of job `models` and the TLA+ jar are added by S1 task 19",
        )],
    ),
    case(
        "comparator-sees-a-difference",
        0,
        "gate-slice",
        &["planted difference not seen: stdout"],
        &[Replace(
            "crates/gate/src/compare.rs",
            "        value_difference(id, \"stdout\", &reference.stdout, &candidate.stdout),\n",
            "",
        )],
    ),
    case(
        "gate-sees-a-wrong-result",
        1,
        "gate-slice",
        &[],
        &[Pending(
            "the subtraction lowering of `generate` is written by S1",
        )],
    ),
    case(
        "audit-sees-an-advisory",
        2,
        "audit",
        &[],
        &[Pending(
            "row `audit` and the advisory database step are added by S2",
        )],
    ),
    case(
        "build-is-offline",
        0,
        "test",
        &["fault_probe_network", "Network is unreachable"],
        &[Append(
            PROBE_LIB,
            "\n#[cfg(test)]\nmod fault_probe {\n    #[test]\n    fn fault_probe_network() {\n        \
             connect();\n    }\n\n    fn connect() {\n        \
             let stream = std::net::TcpStream::connect((\"1.1.1.1\", 443));\n        \
             assert!(stream.is_ok(), \"{stream:?}\");\n    }\n}\n",
        )],
    ),
    Case {
        status: 2,
        cause: None,
        ..case(
            "vendored-dependency-is-missing",
            0,
            "gate-build",
            &["sonic-rs", "offline mode (via"],
            &[RemoveDir("vendor/sonic-rs")],
        )
    },
    case("budget-binds", 1, "cost", &[], &[Budget]),
    Case {
        cause: Some("timeout"),
        ..case(
            "limit-is-a-failure",
            0,
            "test",
            &[],
            &[Append(
                PROBE_LIB,
                "\n#[cfg(test)]\nmod fault_probe {\n    #[test]\n    fn fault_probe_sleeps() {\n        \
                 sleeps();\n    }\n\n    fn sleeps() {\n        \
                 std::thread::sleep(std::time::Duration::from_secs(600));\n    }\n}\n",
            )],
        )
    },
    Case {
        cause: Some("unstable"),
        ..case(
            "rerun-does-not-pass",
            0,
            "test",
            &["fault_probe_first_run"],
            &[Append(
                PROBE_LIB,
                "\n#[cfg(test)]\nmod fault_probe {\n    #[test]\n    fn fault_probe_first_run() {\n        \
                 first_run();\n    }\n\n    fn first_run() {\n        \
                 let marker = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../target/fault-rerun\");\n        \
                 let seen = std::path::Path::new(marker).exists();\n        \
                 assert!(std::fs::write(marker, \"\").is_ok());\n        \
                 assert!(seen, \"first run\");\n    }\n}\n",
            )],
        )
    },
    case(
        "adapter-digests-agree",
        1,
        "adapter",
        &[],
        &[Pending(
            "`scripts/build_adapter` and the digest comparison step are added by S1",
        )],
    ),
    case(
        "no-llvm-in-the-executable",
        0,
        "linkage",
        &["libLLVM"],
        &[Llvm],
    ),
];

/// The result of one case run.
enum Verdict {
    Rejected,
    Passed,
    Elsewhere,
}

impl Verdict {
    fn word(&self) -> &'static str {
        match self {
            Verdict::Rejected => "rejected",
            Verdict::Passed => "passed",
            Verdict::Elsewhere => "rejected-elsewhere",
        }
    }
}

/// The observed verdict, rejecting row and exit status.
struct Observed {
    verdict: Verdict,
    row: String,
    status: i32,
}

/// The validated arguments of one run.
struct Request {
    case: &'static Case,
    state: Option<String>,
    stage: u8,
}

/// Runs one acceptance case against the checkout in the working directory.
pub(crate) fn command(args: &[String]) -> Result<(), Failure> {
    let root =
        platform::process::working_directory().map_err(|error| Failure::tool(error.to_string()))?;
    let request = request(&root, args)?;
    let slug = request.case.slug;
    let observed = trial::run(&root, &request).inspect_err(|_| {
        println!("fault {slug} not-run - 2");
    })?;
    let Observed {
        verdict,
        row,
        status,
    } = observed;
    println!("fault {slug} {} {row} {status}", verdict.word());
    match verdict {
        Verdict::Rejected => Ok(()),
        _ => Err(Failure::finding("the expected rejection was not observed")),
    }
}

fn request(root: &Path, args: &[String]) -> Result<Request, Failure> {
    let (slug, state) = match args {
        [slug] => (slug, None),
        [slug, state] => (slug, Some(state.clone())),
        _ => return Err(Failure::tool("usage: gate fault <case-slug> [<state>]")),
    };
    let case = CASES
        .iter()
        .find(|case| case.slug == slug)
        .ok_or_else(|| Failure::tool(format!("unknown case `{slug}`")))?;
    let present = stage(root)?;
    check_state(case, state.as_deref(), present)?;
    check_runnable(case, present)?;
    Ok(Request {
        case,
        state,
        stage: present,
    })
}

fn stage(root: &Path) -> Result<u8, Failure> {
    let path = root.join("crates/gate/stage");
    let text = std::fs::read_to_string(&path).map_err(|error| Failure::at(&path, error))?;
    text.strip_prefix('S')
        .and_then(|digits| digits.parse().ok())
        .filter(|stage| *stage <= 10)
        .ok_or_else(|| Failure::tool(format!("{}: not a stage id", path.display())))
}

fn check_state(case: &Case, state: Option<&str>, present: u8) -> Result<(), Failure> {
    let required = case.slug == "budget-binds" && present == 10;
    let valid = match state {
        Some(state) => required && matches!(state, "s10-before" | "s10-after"),
        None => !required,
    };
    if valid {
        return Ok(());
    }
    Err(Failure::tool(format!(
        "{}: missing, unknown or unexpected state",
        case.slug
    )))
}

fn check_runnable(case: &Case, stage: u8) -> Result<(), Failure> {
    let slug = case.slug;
    if stage < case.since {
        let since = case.since;
        return Err(Failure::tool(format!(
            "{slug}: not run, the case runs from S{since}"
        )));
    }
    for edit in case.edits {
        if let Pending(reason) = edit {
            return Err(Failure::tool(format!("{slug}: not run, {reason}")));
        }
    }
    Ok(())
}
