//! Sans-IO `build.rs` stdout directive parser preserving order and rerun-if-changed semantics.

use crate::error::CrabinaryError;

/// One parsed `cargo::` or legacy `cargo:` instruction emitted by a `build.rs` script.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuildDirective<'a> {
    /// `cargo::rerun-if-changed=PATH` or `cargo:rerun-if-changed=PATH`.
    RerunIfChanged(&'a str),
    /// `cargo::rerun-if-env-changed=VAR` or `cargo:rerun-if-env-changed=VAR`.
    RerunIfEnvChanged(&'a str),
    /// `cargo::rustc-cfg=CFG` or `cargo:rustc-cfg=CFG`.
    RustcCfg(&'a str),
    /// `cargo::rustc-check-cfg=SPEC` or `cargo:rustc-check-cfg=SPEC`.
    RustcCheckCfg(&'a str),
    /// `cargo::rustc-env=VAR=VALUE` or `cargo:rustc-env=VAR=VALUE`.
    RustcEnv {
        /// Environment variable name.
        key: &'a str,
        /// Environment variable value.
        value: &'a str,
    },
    /// `cargo::rustc-link-lib=LIB` or `cargo:rustc-link-lib=LIB`.
    RustcLinkLib(&'a str),
    /// `cargo::rustc-link-search=PATH` or `cargo:rustc-link-search=PATH`.
    RustcLinkSearch(&'a str),
    /// `cargo::rustc-flags=FLAGS` or `cargo:rustc-flags=FLAGS`.
    RustcFlags(&'a str),
    /// `cargo::rustc-link-arg*=ARG` or `cargo:rustc-link-arg*=ARG`.
    RustcLinkArg(&'a str),
    /// Restricted linker argument, retaining its directive key and any `BIN=ARG` selector.
    ScopedLinkArg {
        /// Exact `rustc-link-arg-*` scope, including the legacy cdylib spelling.
        scope: &'a str,
        /// Unmodified argument following the directive separator.
        value: &'a str,
    },
    /// `cargo::warning=MSG` or `cargo:warning=MSG`.
    Warning(&'a str),
    /// `cargo::metadata=KEY=VALUE` or legacy `cargo:KEY=VALUE` metadata.
    Metadata {
        /// Metadata key passed to dependent `DEP_<LINKS>_<KEY>` env vars.
        key: &'a str,
        /// Metadata value.
        value: &'a str,
    },
}

/// Parses `build.rs` stdout lines into `out` in exact emission order, bounded by `max_bytes`.
/// Individual lines are capped at 1 MiB.
///
/// Clears `out` before parsing so callers can reuse vector capacity across build scripts.
/// The output vector is empty on error.
///
/// # Errors
///
/// Returns [`CrabinaryError::WireLengthExceeded`] if `stdout.len() > max_bytes` or an
/// individual line exceeds the 1 MiB cap, or [`CrabinaryError::InvalidInput`] on malformed
/// directives or `cargo::error=` failures.
pub fn parse_build_script_directives<'a>(
    stdout: &'a str,
    max_bytes: usize,
    out: &mut Vec<BuildDirective<'a>>,
) -> Result<(), CrabinaryError> {
    out.clear();
    if stdout.len() > max_bytes {
        return Err(CrabinaryError::WireLengthExceeded {
            length: stdout.len(),
            limit: max_bytes,
        });
    }
    for (idx, line) in stdout.lines().enumerate() {
        const MAX_LINE_BYTES: usize = 1024 * 1024;
        if line.len() > MAX_LINE_BYTES {
            out.clear();
            return Err(CrabinaryError::WireLengthExceeded {
                length: line.len(),
                limit: MAX_LINE_BYTES,
            });
        }
        let Some(rest) = line.strip_prefix("cargo:") else {
            continue;
        };
        let modern = rest.strip_prefix(':');
        match parse_directive(modern.unwrap_or(rest), modern.is_some(), idx + 1) {
            Ok(directive) => out.push(directive),
            Err(error) => {
                out.clear();
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Returns `true` when `directives` contains at least one `rerun-if-changed` directive.
///
/// A full package scan is required only in absence of both rerun directive kinds
/// (`rerun-if-changed` and `rerun-if-env-changed`); either kind suppresses the scan.
#[must_use]
pub fn has_rerun_if_changed(directives: &[BuildDirective<'_>]) -> bool {
    directives.iter().any(|d| {
        matches!(
            d,
            BuildDirective::RerunIfChanged(_) | BuildDirective::RerunIfEnvChanged(_)
        )
    })
}

fn parse_directive(
    rest: &str,
    new_syntax: bool,
    line_no: usize,
) -> Result<BuildDirective<'_>, CrabinaryError> {
    if rest.contains('\0') {
        return Err(directive_err(line_no, "directive contains NUL byte"));
    }
    let Some((key, raw_value)) = rest.split_once('=') else {
        return Err(directive_err(line_no, "directive missing `=` separator"));
    };
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return Err(directive_err(line_no, "directive has invalid key"));
    }
    let value = raw_value.trim_end_matches([' ', '\t']);
    match key {
        "rerun-if-changed" => non_empty(value, line_no, key).map(BuildDirective::RerunIfChanged),
        "rerun-if-env-changed" => {
            non_empty(value, line_no, key).map(BuildDirective::RerunIfEnvChanged)
        }
        "rustc-cfg" => non_empty(value, line_no, key).map(BuildDirective::RustcCfg),
        "rustc-check-cfg" => non_empty(value, line_no, key).map(BuildDirective::RustcCheckCfg),
        "rustc-env" => parse_kv(value, line_no, key)
            .map(|(k, v)| BuildDirective::RustcEnv { key: k, value: v }),
        "rustc-link-lib" => non_empty(value, line_no, key).map(BuildDirective::RustcLinkLib),
        "rustc-link-search" => non_empty(value, line_no, key).map(BuildDirective::RustcLinkSearch),
        "rustc-flags" => {
            let mut tokens = non_empty(value, line_no, key)?.split_whitespace();
            while let Some(token) = tokens.next() {
                let Some(arg) = token
                    .strip_prefix("-l")
                    .or_else(|| token.strip_prefix("-L"))
                else {
                    return Err(directive_err(
                        line_no,
                        "`rustc-flags` accepts only -l and -L",
                    ));
                };
                if arg.is_empty() && tokens.next().is_none_or(|arg| arg.starts_with('-')) {
                    return Err(directive_err(line_no, "missing linker flag value"));
                }
            }
            Ok(BuildDirective::RustcFlags(value))
        }
        "rustc-link-arg" => non_empty(value, line_no, key).map(BuildDirective::RustcLinkArg),
        "rustc-link-arg-bin"
        | "rustc-link-arg-bins"
        | "rustc-link-arg-tests"
        | "rustc-link-arg-examples"
        | "rustc-link-arg-benches"
        | "rustc-cdylib-link-arg"
        | "rustc-link-arg-cdylib" => {
            if key == "rustc-link-arg-bin" {
                let (_, arg) = parse_kv(value, line_no, key)?;
                non_empty(arg, line_no, key)?;
            }
            Ok(BuildDirective::ScopedLinkArg {
                scope: key,
                value: non_empty(value, line_no, key)?,
            })
        }
        "warning" => Ok(BuildDirective::Warning(value)),
        "error" => Err(directive_err(
            line_no,
            &format!("build script emitted error directive: {value}"),
        )),
        "metadata" if new_syntax => parse_kv(value, line_no, key)
            .map(|(k, v)| BuildDirective::Metadata { key: k, value: v }),
        _ if !new_syntax => Ok(BuildDirective::Metadata { key, value }),
        _ => Err(directive_err(
            line_no,
            &format!("unknown `cargo::` directive `{key}`"),
        )),
    }
}

fn non_empty<'a>(val: &'a str, line_no: usize, key: &str) -> Result<&'a str, CrabinaryError> {
    if val.is_empty() {
        return Err(directive_err(
            line_no,
            &format!("directive `{key}` requires a non-empty value"),
        ));
    }
    Ok(val)
}

fn parse_kv<'a>(
    val: &'a str,
    line_no: usize,
    key: &str,
) -> Result<(&'a str, &'a str), CrabinaryError> {
    let Some((k, v)) = val.split_once('=') else {
        return Err(directive_err(
            line_no,
            &format!("directive `{key}` requires `KEY=VALUE`"),
        ));
    };
    if k.is_empty() || k.chars().any(char::is_whitespace) {
        return Err(directive_err(
            line_no,
            &format!("directive `{key}` has empty or whitespace key"),
        ));
    }
    Ok((k, v))
}

fn directive_err(line_no: usize, detail: &str) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "build_script",
        detail: format!("line {line_no}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_script_discards_prior_directives_and_rejects_non_link_flags() {
        for bad in [
            "cargo::error=failure",
            "cargo::rustc-flags=-Copt-level=3",
            "cargo::rustc-link-arg-bin=oops",
        ] {
            let mut out = Vec::new();
            let stdout = format!("cargo:rustc-cfg=partial\n{bad}");
            assert!(parse_build_script_directives(&stdout, 1024, &mut out).is_err());
            assert_eq!(out, Vec::<BuildDirective<'_>>::new());
        }
    }

    #[test]
    fn preserves_directive_order_across_new_and_legacy_syntax() -> Result<(), CrabinaryError> {
        let stdout = "\
ordinary log line
cargo::rerun-if-changed=build.rs\r
cargo:rerun-if-env-changed=MY_FLAG
cargo::rustc-cfg=feature=\"fast\"
cargo:rustc-check-cfg=cfg(feature, values(\"fast\"))
cargo::rustc-env=GENERATED_VER=123
cargo:rustc-link-lib=static=foo
cargo::rustc-link-search=native=/opt/lib
cargo:rustc-flags=-l bar -L /usr/local/lib
cargo::rustc-link-arg=-Wl,--as-needed
cargo:warning=watch out
cargo::metadata=include_dir=/tmp/inc
cargo:custom_meta=abc=def
";
        let mut out = Vec::new();
        parse_build_script_directives(stdout, 4096, &mut out)?;
        assert!(has_rerun_if_changed(&out));
        assert_eq!(
            out,
            vec![
                BuildDirective::RerunIfChanged("build.rs"),
                BuildDirective::RerunIfEnvChanged("MY_FLAG"),
                BuildDirective::RustcCfg("feature=\"fast\""),
                BuildDirective::RustcCheckCfg("cfg(feature, values(\"fast\"))"),
                BuildDirective::RustcEnv {
                    key: "GENERATED_VER",
                    value: "123",
                },
                BuildDirective::RustcLinkLib("static=foo"),
                BuildDirective::RustcLinkSearch("native=/opt/lib"),
                BuildDirective::RustcFlags("-l bar -L /usr/local/lib"),
                BuildDirective::RustcLinkArg("-Wl,--as-needed"),
                BuildDirective::Warning("watch out"),
                BuildDirective::Metadata {
                    key: "include_dir",
                    value: "/tmp/inc",
                },
                BuildDirective::Metadata {
                    key: "custom_meta",
                    value: "abc=def",
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn detects_missing_rerun_if_changed_and_rejects_malformed_or_oversized()
    -> Result<(), CrabinaryError> {
        let mut out = Vec::new();
        parse_build_script_directives("cargo::warning=hi\n", 1024, &mut out)?;
        assert!(!has_rerun_if_changed(&out));

        assert!(matches!(
            parse_build_script_directives("cargo::warning=too-big", 4, &mut out),
            Err(CrabinaryError::WireLengthExceeded { .. })
        ));
        for bad in [
            "cargo::unknown-key=1\n",
            "cargo::rustc-env=NO_EQUALS\n",
            "cargo::metadata=NO_EQUALS\n",
            "cargo:no_equals\n",
            "cargo::error=boom\n",
            "cargo::rerun-if-changed=\n",
            "cargo::warning=nul\0byte\n",
        ] {
            assert!(
                parse_build_script_directives(bad, 1024, &mut out).is_err(),
                "expected failure for {bad:?}"
            );
        }
        Ok(())
    }
}
