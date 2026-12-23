//! Pinned Cargo message formats and protocol decoding (S1 task 16).

use std::ffi::OsString;

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

const JSON_FORMATS: [&str; 4] = [
    "json",
    "json-diagnostic-short",
    "json-diagnostic-rendered-ansi",
    "json-render-diagnostics",
];

/// Why the original message-format arguments cannot be prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// The arguments name more than one message kind.
    Conflict,
    /// A value is not one of the six message-format values.
    InvalidFormat,
}

/// The prepared Cargo arguments and whether protocol bytes are user-visible.
#[derive(Clone)]
pub struct Prepared {
    /// Arguments with the coordinator's message format applied.
    pub args: Vec<OsString>,
    /// Whether the user asked for JSON messages.
    pub forward_protocol: bool,
}

/// One decoded Cargo protocol event.
pub enum Event {
    /// A `compiler-artifact` message.
    Artifact(Artifact),
    /// A valid `build-finished` message and its success flag.
    Finished(bool),
    /// Any other valid message.
    Other,
}

/// The validated fields of one `compiler-artifact` message.
pub struct Artifact {
    /// The Cargo package id.
    pub package_id: String,
    /// The manifest path.
    pub manifest_path: String,
    /// The target name from Cargo.
    pub target_name: String,
    /// The effective optimization level.
    pub opt_level: String,
    /// The effective debug information setting as text.
    pub debuginfo: String,
    /// Whether the target is a test harness.
    pub test: bool,
    /// The output file paths.
    pub filenames: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Human,
    Short,
    Json,
}

fn category(token: &str) -> Result<Category, PrepareError> {
    match token {
        "human" => Ok(Category::Human),
        "short" => Ok(Category::Short),
        _ if JSON_FORMATS.contains(&token) => Ok(Category::Json),
        _ => Err(PrepareError::InvalidFormat),
    }
}

fn tokens(value: &str) -> Result<Vec<Category>, PrepareError> {
    value.split(',').map(category).collect()
}

fn format_value(args: &[OsString], index: usize) -> Result<(&str, usize), PrepareError> {
    let arg = args
        .get(index)
        .and_then(|arg| arg.to_str())
        .ok_or(PrepareError::InvalidFormat)?;
    if arg == "--message-format" {
        let value = args
            .get(index + 1)
            .and_then(|value| value.to_str())
            .ok_or(PrepareError::InvalidFormat)?;
        return Ok((value, 2));
    }
    arg.strip_prefix("--message-format=")
        .map(|value| (value, 1))
        .ok_or(PrepareError::InvalidFormat)
}

fn format_at(
    args: &[OsString],
    index: usize,
) -> Result<Option<(Vec<Category>, usize)>, PrepareError> {
    let arg = args
        .get(index)
        .and_then(|arg| arg.to_str())
        .ok_or(PrepareError::InvalidFormat)?;
    if arg != "--message-format" && !arg.starts_with("--message-format=") {
        return Ok(None);
    }
    let (value, step) = format_value(args, index)?;
    Ok(Some((tokens(value)?, step)))
}

fn collect_categories(args: &[OsString]) -> Result<Vec<Category>, PrepareError> {
    let boundary = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let mut found = Vec::new();
    let mut index = 1;
    while index < boundary {
        if let Some((mut parsed, step)) = format_at(args, index)? {
            found.append(&mut parsed);
            index += step;
        } else {
            index += 1;
        }
    }
    Ok(found)
}

fn distinct(categories: &[Category]) -> Vec<Category> {
    let mut seen = Vec::new();
    for category in categories {
        if !seen.contains(category) {
            seen.push(*category);
        }
    }
    seen
}

fn rewrite_text_value(value: &str) -> String {
    let mut out = Vec::new();
    for token in value.split(',') {
        match token {
            "human" => out.push("json-render-diagnostics".to_owned()),
            "short" => {
                out.push("json-diagnostic-short".to_owned());
                out.push("json-render-diagnostics".to_owned());
            }
            other => out.push(other.to_owned()),
        }
    }
    out.join(",")
}

fn rewrite_json_value(value: &str) -> String {
    value.to_owned()
}

fn rewrite_one(args: &mut [OsString], index: usize, rewrite: fn(&str) -> String) -> usize {
    let arg = args[index].to_string_lossy().into_owned();
    if arg == "--message-format" {
        if let Some(next) = args.get(index + 1) {
            let value = next.to_string_lossy();
            args[index + 1] = OsString::from(rewrite(&value));
        }
        return 2;
    }
    if let Some(value) = arg.strip_prefix("--message-format=") {
        args[index] = OsString::from(format!("--message-format={}", rewrite(value)));
    }
    1
}

fn rewrite_args(args: &[OsString], rewrite: fn(&str) -> String) -> Vec<OsString> {
    let boundary = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let mut out = args.to_vec();
    let mut index = 1;
    while index < boundary && index < out.len() {
        let step = rewrite_one(&mut out, index, rewrite);
        index += step;
    }
    out
}

fn insert_format(args: &[OsString]) -> Vec<OsString> {
    let mut with_format = Vec::with_capacity(args.len() + 1);
    if let Some(command) = args.first() {
        with_format.push(command.clone());
    }
    with_format.push(OsString::from("--message-format=json-render-diagnostics"));
    with_format.extend(args.iter().skip(1).cloned());
    with_format
}

/// Parses and rewrites the `--message-format` arguments before the first `--`.
pub fn prepare(args: &[OsString]) -> Result<Prepared, PrepareError> {
    let categories = collect_categories(args)?;
    let kinds = distinct(&categories);
    if kinds.len() > 1 {
        return Err(PrepareError::Conflict);
    }
    if kinds.is_empty() {
        return Ok(Prepared {
            args: insert_format(args),
            forward_protocol: false,
        });
    }
    let forward_protocol = kinds[0] == Category::Json;
    let rewrite = if forward_protocol {
        rewrite_json_value
    } else {
        rewrite_text_value
    };
    Ok(Prepared {
        args: rewrite_args(args, rewrite),
        forward_protocol,
    })
}

fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn string_array_at_least(value: &Value, key: &str, min_len: usize) -> Option<Vec<String>> {
    let array = value.get(key)?.as_array()?;
    if array.len() < min_len {
        return None;
    }
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        out.push(item.as_str()?.to_owned());
    }
    Some(out)
}

fn string_array(value: &Value, key: &str) -> Option<Vec<String>> {
    string_array_at_least(value, key, 0)
}

fn nonempty_string_array(value: &Value, key: &str) -> Option<Vec<String>> {
    string_array_at_least(value, key, 1)
}

fn debuginfo_text(profile: &Value) -> Option<String> {
    let value = profile.get("debuginfo")?;
    if let Some(number) = value.as_u64() {
        return Some(number.to_string());
    }
    value.as_str().map(str::to_owned)
}

fn decode_target_name(target: &Value) -> Option<String> {
    nonempty_string_array(target, "kind")?;
    Some(string_field(target, "name")?.to_owned())
}

fn decode_profile(profile: &Value) -> Option<(String, String, bool)> {
    Some((
        string_field(profile, "opt_level")?.to_owned(),
        debuginfo_text(profile)?,
        profile.get("test")?.as_bool()?,
    ))
}

fn decode_artifact(value: &Value) -> Option<Artifact> {
    let target = value.get("target")?;
    let profile = value.get("profile")?;
    let target_name = decode_target_name(target)?;
    let (opt_level, debuginfo, test) = decode_profile(profile)?;
    Some(Artifact {
        package_id: string_field(value, "package_id")?.to_owned(),
        manifest_path: string_field(value, "manifest_path")?.to_owned(),
        target_name,
        opt_level,
        debuginfo,
        test,
        filenames: string_array(value, "filenames")?,
    })
}

/// Decodes one Cargo protocol line; `None` means malformed JSON or a missing
/// required field.
#[must_use]
pub fn decode_line(line: &[u8]) -> Option<Event> {
    let value: Value = sonic_rs::from_slice(line).ok()?;
    let reason = value.get("reason")?.as_str()?;
    match reason {
        "compiler-artifact" => Some(Event::Artifact(decode_artifact(&value)?)),
        "build-finished" => Some(Event::Finished(value.get("success")?.as_bool()?)),
        _ => Some(Event::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, PrepareError, Prepared, prepare};
    use std::ffi::OsString;

    fn args(input: &[&str]) -> Vec<OsString> {
        input.iter().map(OsString::from).collect()
    }

    fn prepare_ok(input: &[&str]) -> Prepared {
        prepare(&args(input)).expect("format prepares")
    }

    fn check_inserts_json_render_for_no_format() {
        let prepared = prepare_ok(&["build", "--offline"]);
        assert!(!prepared.forward_protocol);
        assert_eq!(prepared.args[1], "--message-format=json-render-diagnostics");
    }

    #[test]
    fn inserts_json_render_for_no_format() {
        check_inserts_json_render_for_no_format();
    }

    fn check_rewrites_text_formats() {
        let short = prepare_ok(&["build", "--message-format=short"]);
        assert_eq!(
            short.args[1],
            "--message-format=json-diagnostic-short,json-render-diagnostics"
        );
        let human = prepare_ok(&["build", "--message-format=human"]);
        assert_eq!(human.args[1], "--message-format=json-render-diagnostics");
    }

    #[test]
    fn rewrites_text_formats() {
        check_rewrites_text_formats();
    }

    fn check_keeps_json_formats_and_preserves_after_separator() {
        let prepared = prepare_ok(&[
            "run",
            "--message-format=json",
            "--",
            "--message-format=human",
        ]);
        assert!(prepared.forward_protocol);
        assert_eq!(prepared.args[3], "--message-format=human");
    }

    #[test]
    fn keeps_json_formats_and_preserves_after_separator() {
        check_keeps_json_formats_and_preserves_after_separator();
    }

    fn check_rejects_two_kinds() {
        for input in [
            &["build", "--message-format=human,json"][..],
            &["build", "--message-format=short,json-diagnostic-short"][..],
            &["build", "--message-format=human", "--message-format=short"][..],
        ] {
            assert!(matches!(prepare(&args(input)), Err(PrepareError::Conflict)));
        }
    }

    #[test]
    fn rejects_two_kinds() {
        check_rejects_two_kinds();
    }

    fn check_decodes_build_finished_and_artifact_validation() {
        assert!(matches!(
            super::decode_line(b"{\"reason\":\"build-finished\",\"success\":true}"),
            Some(Event::Finished(true))
        ));
        assert!(super::decode_line(b"{\"reason\":\"build-finished\",\"success\":1}").is_none());
        assert!(super::decode_line(b"not json").is_none());
        let artifact = br#"{"reason":"compiler-artifact","package_id":"path+file:///w#0.1.0","manifest_path":"/w/Cargo.toml","target":{"kind":["lib"],"name":"w"},"profile":{"opt_level":"0","debuginfo":2,"test":false},"filenames":["/w/libw.rlib"],"fresh":false}"#;
        let Some(Event::Artifact(artifact)) = super::decode_line(artifact) else {
            panic!("artifact should decode");
        };
        assert_eq!(artifact.target_name, "w");
        assert_eq!(artifact.debuginfo, "2");
    }

    #[test]
    fn decodes_build_finished_and_artifact_validation() {
        check_decodes_build_finished_and_artifact_validation();
    }
}
