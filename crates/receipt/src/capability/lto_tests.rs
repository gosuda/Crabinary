use super::lto::{LtoRequested, lto_requested, lto_required};

use crate::lane::{GenerationLane, LaneReason};

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn check_lto(args: &[&str], required: bool, requested: LtoRequested) {
    let owned = self::args(args);
    assert_eq!(lto_required(&owned), required, "{args:?}");
    assert_eq!(lto_requested(&owned), requested, "{args:?}");
}

#[test]
fn lto_predicate_and_requested_mode() {
    check_lto_predicate_and_requested_mode();
}

fn check_lto_predicate_and_requested_mode() {
    use LtoRequested::{Bitcode, Fat, None, Thin, ThinLocal};
    check_lto(&[], false, None);
    check_lto(&["-C", "opt-level=0", "-C", "codegen-units=2"], false, None);
    check_lto(
        &["-C", "opt-level=2", "-C", "codegen-units=2"],
        false,
        ThinLocal,
    );
    check_lto(&["-Copt-level=2", "-Ccodegen-units=2"], false, ThinLocal);
    check_lto(
        &["--codegen", "opt-level=2", "--codegen=codegen-units=2"],
        false,
        ThinLocal,
    );
    check_lto(&["-O"], false, ThinLocal);
    check_lto(&["-C", "opt-level=2", "-C", "codegen-units=1"], false, None);
    check_lto(
        &[
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
            "-C",
            "lto=off",
        ],
        false,
        None,
    );
    check_lto(&["-C", "lto"], true, Fat);
    check_lto(&["-C", "lto=fat"], true, Fat);
    check_lto(&["-C", "lto=yes"], true, Fat);
    check_lto(&["-Clto=thin"], true, Thin);
    check_lto(&["-C", "linker-plugin-lto"], true, Bitcode);
    check_lto(
        &["-C", "linker-plugin-lto=off", "-C", "opt-level=0"],
        false,
        None,
    );
    check_lto(
        &[
            "--crate-type",
            "rlib",
            "-C",
            "embed-bitcode=yes",
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
        ],
        true,
        Bitcode,
    );
    check_lto(
        &[
            "--crate-type=bin",
            "--crate-type=rlib,dylib",
            "-C",
            "embed-bitcode=yes",
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
        ],
        true,
        Bitcode,
    );
    check_lto(
        &[
            "--crate-type=rlib,dylib",
            "--crate-type=bin",
            "-C",
            "embed-bitcode=yes",
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
        ],
        true,
        Bitcode,
    );
    check_lto_bitcode_cases();
}

fn check_lto_bitcode_cases() {
    use LtoRequested::{None, ThinLocal};
    check_lto(
        &[
            "--crate-type=rlib",
            "-C",
            "embed-bitcode=no",
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
        ],
        false,
        ThinLocal,
    );
    check_lto(
        &[
            "--crate-type=rlib",
            "-C",
            "embed-bitcode=yes",
            "-C",
            "lto=off",
        ],
        false,
        None,
    );
    check_lto(
        &[
            "--crate-type",
            "bin",
            "-C",
            "embed-bitcode=yes",
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
        ],
        false,
        ThinLocal,
    );
    check_lto(
        &[
            "-C",
            "opt-level=2",
            "-C",
            "codegen-units=2",
            "--emit=llvm-ir",
        ],
        false,
        None,
    );
}

/// D45: both LTO queries must use the last setting across equivalent spellings.
/// Ignoring underscores wrongly requires bitcode for an rlib with embedding off.
#[test]
fn last_codegen_setting_wins_across_lto_spellings() {
    check_lto_spellings();
}

fn check_lto_spellings() {
    use LtoRequested::{Bitcode, None, ThinLocal};
    for (off, on) in [
        ("-Cembed_bitcode=no", "embed-bitcode=yes"),
        ("-Cembed-bitcode=no", "embed_bitcode=yes"),
    ] {
        check_lto(&["--crate-type=rlib", off], false, None);
        check_lto(&["--crate-type=rlib", off, "-C", on], true, Bitcode);
        check_lto(&["--crate-type=rlib", "-C", on, off], false, None);
    }
    for (on, off) in [
        ("-Clinker_plugin_lto", "linker-plugin-lto=off"),
        ("-Clinker-plugin-lto", "linker_plugin_lto=off"),
    ] {
        check_lto(&[on], true, Bitcode);
        check_lto(&[on, "-C", off], false, None);
        check_lto(&["-C", off, on], true, Bitcode);
    }
    for (one, two) in [
        ("codegen_units=1", "-Ccodegen-units=2"),
        ("codegen-units=1", "-Ccodegen_units=2"),
    ] {
        check_lto(&["-O", two, "-C", one], false, None);
        check_lto(&["-O", "-C", one, two], false, ThinLocal);
    }
}

#[test]
fn lto_performed_mode() {
    check_lto_performed_mode();
}

fn check_lto_performed_mode() {
    let reference_code = GenerationLane::ReferenceCode {
        reason: LaneReason::new("miss").unwrap(),
        capability: None,
    };
    assert_eq!(
        LtoRequested::Fat
            .performed(&GenerationLane::ProductCode)
            .as_str(),
        "none"
    );
    assert_eq!(LtoRequested::Fat.performed(&reference_code).as_str(), "fat");
    assert_eq!(
        LtoRequested::Bitcode.performed(&GenerationLane::ProductCode),
        LtoRequested::None
    );
    assert_eq!(
        LtoRequested::Bitcode.performed(&reference_code),
        LtoRequested::Bitcode
    );
    assert_eq!(LtoRequested::ThinLocal.as_str(), "thin-local");
    assert_eq!(LtoRequested::None.as_str(), "none");
}
