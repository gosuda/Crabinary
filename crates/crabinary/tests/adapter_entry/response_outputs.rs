use std::fs::{self, File};
use std::io;
use std::path::Path;

const BASE_ARGS: &[&str] = &[
    "-Cpanic=abort",
    "-Cembed-bitcode=no",
    "--crate-name",
    "guard",
    "--crate-type=rlib",
    "--edition=2024",
];
const SOURCE: &str = "#[unsafe(no_mangle)] pub extern \"C\" fn value() -> u32 { 7 }\n";
const SENTINEL: &[u8] = b"sentinel-not-a-compiler-output\n";
const CANDIDATE: &str = "{\"capabilities\":[],\"capability\":\"generate.core\",\
     \"front\":\"ReferenceFront\",\"lane\":\"ProductCode\"}\n";
const LINK: &str = "libguard.rlib";

struct Case<'a> {
    label: &'a str,
    direct_emit: Option<&'a str>,
    response_file: &'a str,
    response: &'a str,
    output: &'a str,
}

const DEP_INFO_CASE: Case<'static> = Case {
    label: "response-dep-info",
    direct_emit: Some("--emit=dep-info,link"),
    response_file: "build.rsp",
    response: "--emit=dep-info=guard.d,link\n",
    output: "guard.d",
};

#[test]
fn forced_miss_stages_response_dep_info_output() -> io::Result<()> {
    check_case(&DEP_INFO_CASE)
}

const METADATA_CASE: Case<'static> = Case {
    label: "response-metadata",
    direct_emit: None,
    response_file: "build.rsp",
    response: "--emit=metadata=guard.rmeta,link\n",
    output: "guard.rmeta",
};

#[test]
fn forced_miss_stages_response_metadata_output() -> io::Result<()> {
    check_case(&METADATA_CASE)
}

const L_EMIT_VALUE_METADATA_CASE: Case<'static> = Case {
    label: "response-l-emit-value-metadata",
    direct_emit: None,
    response_file: "build.rsp",
    response: "-L\n--emit\n--emit\nmetadata=guard.rmeta,link\n",
    output: "guard.rmeta",
};

#[test]
fn response_l_emit_value_metadata_output() -> io::Result<()> {
    check_case(&L_EMIT_VALUE_METADATA_CASE)
}

const L_DASH_OTHER_IMPLICIT_DEP_INFO_CASE: Case<'static> = Case {
    label: "response-l-dash-other-implicit-dep-info",
    direct_emit: None,
    response_file: "build.rsp",
    response: "-L\n-other\n--emit=dep-info,link\n",
    output: "guard.d",
};

#[test]
fn response_l_dash_other_implicit_dep_info_output() -> io::Result<()> {
    check_case(&L_DASH_OTHER_IMPLICIT_DEP_INFO_CASE)
}

const SHELL_METADATA_CASE: Case<'static> = Case {
    label: "shell-response-metadata",
    direct_emit: None,
    response_file: "shell:build.rsp",
    response: "--emit=metadata=guard.rmeta,link\n",
    output: "guard.rmeta",
};

#[test]
fn shell_response_metadata_output() -> io::Result<()> {
    check_case(&SHELL_METADATA_CASE)
}

fn check_case(case: &Case<'_>) -> io::Result<()> {
    let root = super::scratch::directory(case.label)?;
    fs::write(root.join("unit.rs"), SOURCE)?;
    fs::write(root.join(case.response_file), case.response)?;
    let response_arg = format!("@{}", case.response_file);
    let mut argv = BASE_ARGS.to_vec();
    argv.extend(case.direct_emit);
    argv.extend([response_arg.as_str(), "unit.rs"]);
    check_pin(root.as_path(), &argv, case.output)?;
    check_forced(root.as_path(), &argv, case.output)
}

fn check_pin(root: &Path, argv: &[&str], output: &str) -> io::Result<()> {
    let pin = std::process::Command::new(super::toolchain_rustc())
        .current_dir(root)
        .args(argv)
        .output()?;
    assert!(
        pin.status.success(),
        "pinned compile: {} stderr: {}",
        pin.status,
        String::from_utf8_lossy(&pin.stderr)
    );
    assert_eq!(pin.stdout, b"");
    assert!(
        fs::metadata(root.join(LINK))?.len() > 0,
        "pinned link missing"
    );
    let written = fs::read(root.join(output))?;
    assert_ne!(written.as_slice(), SENTINEL, "pinned output not written");
    assert_ne!(written.as_slice(), b"", "pinned output empty");
    if output == "guard.d" {
        assert!(
            written
                .windows(b"unit.rs".len())
                .any(|window| window == b"unit.rs"),
            "pinned dep-info lacks unit.rs"
        );
    }
    fs::remove_file(root.join(LINK))?;
    Ok(())
}

fn check_forced(root: &Path, argv: &[&str], output: &str) -> io::Result<()> {
    fs::write(root.join(output), SENTINEL)?;
    let candidate = root.join("candidate.json");
    fs::write(&candidate, CANDIDATE)?;
    let forced = super::role(root)
        .args(argv)
        .env("CRABINARY_FORCE_LANE", "ProductCode")
        .env("CRABINARY_CANDIDATE_FD", "0")
        .stdin(File::open(&candidate)?)
        .output()?;
    assert_eq!(
        forced.status.code(),
        Some(101),
        "expected forced miss, stderr: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert!(
        forced
            .stderr
            .starts_with(br#"{"miss":{"capability":"generate.core","#),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert_eq!(forced.stdout, b"");
    assert_eq!(
        fs::read(root.join(output))?.as_slice(),
        SENTINEL,
        "forced miss overwrote {output}"
    );
    assert!(
        fs::metadata(root.join(LINK)).is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
        "forced miss leaked {LINK}"
    );
    Ok(())
}
