//! Pinned Cargo 1.101.0 `rustc` argument prefix decoding for configured unit profile facts (D51).

use std::ffi::OsString;

use receipt::receipt::UnitProfile;

/// Extracts Cargo 1.101.0's configured unit profile from the compiler argument prefix preceding `-C metadata=`.
#[must_use]
pub(crate) fn extract_unit_profile(profile_name: String, args: &[OsString]) -> UnitProfile {
    let prefix = profile_args_prefix(args);
    UnitProfile {
        debuginfo: crate::role::unit_args::unit_debuginfo(prefix),
        name: profile_name,
        opt_level: prefix_opt_level(prefix),
        test: prefix_test_mode(prefix),
    }
}

fn profile_args_prefix(args: &[OsString]) -> &[OsString] {
    let mut idx = 0;
    while idx < args.len() {
        if is_metadata_codegen_at(args, idx) {
            return &args[..idx];
        }
        idx += 1;
    }
    args
}

fn is_metadata_codegen_at(args: &[OsString], idx: usize) -> bool {
    let Some(text) = args[idx].to_str() else {
        return false;
    };
    if matches!(text, "-C" | "--codegen") {
        return args
            .get(idx + 1)
            .and_then(|val| val.to_str())
            .is_some_and(|val| val.starts_with("metadata="));
    }
    if let Some(rest) = text.strip_prefix("--codegen=") {
        return rest.starts_with("metadata=");
    }
    text.strip_prefix("-C").is_some_and(|rest| {
        !text.starts_with("--") && rest.trim_start_matches('=').starts_with("metadata=")
    })
}

fn prefix_opt_level(prefix: &[OsString]) -> String {
    let mut level = String::from("0");
    let mut iter = prefix.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "-O" {
            level = String::from("2");
        } else if let Some(opt) = crate::role::unit_args::step_codegen_arg(text, &mut iter)
            && let Some(val) = opt.strip_prefix("opt-level=")
        {
            val.clone_into(&mut level);
        }
    }
    level
}

fn prefix_test_mode(prefix: &[OsString]) -> bool {
    let mut iter = prefix.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--test" || text == "--cfg=test" {
            return true;
        }
        if text == "--cfg" && iter.next().and_then(|val| val.to_str()) == Some("test") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::extract_unit_profile;

    fn os_words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn check_extract_unit_profile_handles_harness_free_cfg_test_and_rustflags() {
        let harness_free = os_words(&[
            "--crate-name",
            "raw_test",
            "-C",
            "debuginfo=2",
            "--cfg",
            "test",
            "--check-cfg",
            "cfg(docsrs,test)",
            "-C",
            "metadata=abc123",
            "-C",
            "opt-level=1",
            "-C",
            "debuginfo=0",
        ]);
        let prof = extract_unit_profile(String::from("test"), &harness_free);
        assert_eq!(prof.opt_level, "0");
        assert_eq!(prof.debuginfo, "2");
        assert!(prof.test);

        let trailing_rustflags = os_words(&[
            "--crate-name",
            "lib_unit",
            "--check-cfg",
            "cfg(docsrs,test)",
            "-C",
            "metadata=def456",
            "--cfg",
            "test",
        ]);
        let lib_prof = extract_unit_profile(String::from("dev"), &trailing_rustflags);
        assert!(!lib_prof.test);
    }

    #[test]
    fn extract_unit_profile_handles_harness_free_cfg_test_and_rustflags() {
        check_extract_unit_profile_handles_harness_free_cfg_test_and_rustflags();
    }
}
