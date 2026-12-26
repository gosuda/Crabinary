//! The profile facts of one unit receipt, and the arguments that decide them.

use std::ffi::OsString;

use receipt::receipt::ProfileFacts;

fn profile_name() -> String {
    std::env::var("CRABINARY_PROFILE").unwrap_or_else(|_| "dev".to_owned())
}

fn codegen_attached<'a>(text: &'a str, joined: &str) -> Option<&'a str> {
    for prefix in ["-C", "--codegen"] {
        if let Some(value) = text.strip_prefix(prefix)
            && let Some(value) = value.strip_prefix(joined)
        {
            return Some(value);
        }
    }
    None
}

fn codegen_value(args: &[OsString], key: &str, default: &str) -> String {
    let joined = format!("{key}=");
    let mut result = default.to_owned();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if let Some(value) = codegen_attached(text, &joined) {
            value.clone_into(&mut result);
        } else if matches!(text, "-C" | "--codegen")
            && let Some(value) = rest.next().and_then(|value| value.to_str())
            && let Some(value) = value.strip_prefix(&joined)
        {
            value.clone_into(&mut result);
        }
    }
    result
}

pub(super) fn profile_facts(args: &[OsString]) -> ProfileFacts {
    let opt_level = codegen_value(args, "opt-level", "0");
    let debuginfo = codegen_value(args, "debuginfo", "0");
    let test = test_harness(args);
    ProfileFacts::new(profile_name(), opt_level, debuginfo, test)
}

/// Whether Cargo built this unit as a test or bench target. A harness unit
/// passes `--test`. A `harness = false` target passes `--cfg test` instead,
/// and Cargo still reports `profile.test` true for it.
fn test_harness(args: &[OsString]) -> bool {
    args.iter()
        .any(|arg| arg == "--test" || arg == "--cfg=test")
        || args
            .windows(2)
            .any(|pair| pair[0] == "--cfg" && pair[1] == "test")
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::test_harness;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn check_cargo_test_unit_forms() {
        assert!(test_harness(&args(&["--test"])));
        assert!(test_harness(&args(&["--cfg", "test"])));
        assert!(test_harness(&args(&["--cfg=test"])));
        assert!(!test_harness(&args(&["--cfg", "feature=\"test\""])));
        assert!(!test_harness(&args(&["--check-cfg", "cfg(docsrs,test)"])));
        assert!(!test_harness(&args(&["--emit=dep-info,link"])));
    }

    #[test]
    fn a_cargo_test_or_bench_target_is_a_test_unit() {
        check_cargo_test_unit_forms();
    }
}
