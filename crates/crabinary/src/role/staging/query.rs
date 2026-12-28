//! Output-free compiler requests that stop before compilation.

use std::ffi::OsString;

use super::{options, takes_separate_value};

/// Only requests the pin stops on stdout before compilation need no staging.
/// The pin expands response files before parsing options, so `@` and non-UTF-8
/// tokens are rejected anywhere. It fails unknown print kinds before compiling,
/// so only the link-only kinds continue to compilation.
pub(crate) fn stdout_query(args: &[OsString]) -> bool {
    if args
        .iter()
        .any(|arg| arg.as_encoded_bytes().starts_with(b"@") || arg.to_str().is_none())
    {
        return false;
    }
    let mut stops = args.is_empty();
    let mut target = EffectiveHelp::default();
    let mut rest = options(args).iter();
    while let Some(arg) = rest.next() {
        let Some(terminal) = arg
            .to_str()
            .and_then(|text| step(text, &mut rest, &mut target))
        else {
            return false;
        };
        stops |= terminal;
    }
    stops || target.is_help()
}

/// Whether one option stops the compiler; `None` when that is not proven.
fn step(
    text: &str,
    rest: &mut std::slice::Iter<'_, OsString>,
    target: &mut EffectiveHelp,
) -> Option<bool> {
    match text {
        "--help" | "--version" => return Some(true),
        "--verbose" | "--test" => return Some(false),
        _ => {}
    }
    if let Some((name, value)) = text.split_once('=').filter(|_| text.starts_with("--")) {
        return classify(name, value, target);
    }
    if takes_separate_value(text) {
        return classify(text, rest.next()?.to_str()?, target);
    }
    if let Some(name) = text.get(..2).filter(|name| takes_separate_value(name)) {
        return classify(name, &text[2..], target);
    }
    if let Some(short) = text.strip_prefix('-') {
        return short.bytes().try_fold(false, |terminal, byte| match byte {
            b'h' | b'V' => Some(true),
            b'v' | b'O' | b'g' => Some(terminal),
            _ => None,
        });
    }
    Some(false)
}

fn classify(name: &str, value: &str, target: &mut EffectiveHelp) -> Option<bool> {
    match name {
        "--print" => {
            let (kind, out) = value.split_once('=').unwrap_or((value, "-"));
            (out == "-").then_some(!matches!(kind, "link-args" | "native-static-libs"))
        }
        "--explain" => Some(true),
        "-C" | "--codegen" => target.observe_codegen(value),
        "-W" | "--warn" => Some(matches!(value, "help" | "all")),
        "-A" | "--allow" | "-D" | "--deny" | "-F" | "--forbid" | "--force-warn" => {
            Some(value == "help")
        }
        _ => Some(false),
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum FeatureHelp {
    #[default]
    Empty,
    Help,
    Other,
}

#[derive(Default)]
struct EffectiveHelp {
    cpu_help: bool,
    feature: FeatureHelp,
}

impl EffectiveHelp {
    fn is_help(&self) -> bool {
        self.cpu_help || self.feature == FeatureHelp::Help
    }

    fn observe_codegen(&mut self, value: &str) -> Option<bool> {
        if matches!(value, "help" | "passes=list") {
            return Some(true);
        }
        let Some((name, inner)) = value.split_once('=') else {
            return match value {
                "target-cpu" | "target_cpu" | "target-feature" | "target_feature" => None,
                _ => Some(false),
            };
        };
        match name {
            "target-cpu" | "target_cpu" => self.cpu_help = inner == "help",
            "target-feature" | "target_feature" => self.observe_feature(inner),
            _ => {}
        }
        Some(false)
    }

    fn observe_feature(&mut self, value: &str) {
        self.feature = match (self.feature, value) {
            (FeatureHelp::Empty, "help") => FeatureHelp::Help,
            (FeatureHelp::Empty, "") => FeatureHelp::Empty,
            _ => FeatureHelp::Other,
        };
    }
}
