use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Null,
    Bool(bool),
    UInt(u64),
    Str(String),
    Array(Vec<Value>),
    Object(Vec<(&'static str, Value)>),
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<u64> for Value {
    fn from(value: u64) -> Self {
        Self::UInt(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Str(value.to_owned())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(items: Vec<T>) -> Self {
        Self::Array(items.into_iter().map(Into::into).collect())
    }
}

pub(super) fn object<const N: usize>(fields: [(&'static str, Value); N]) -> Value {
    Value::Object(Vec::from(fields))
}

pub(super) fn to_line(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::UInt(number) => {
            let _ = write!(out, "{number}");
        }
        Value::Str(text) => write_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (index, (key, field)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(out, key);
                out.push(':');
                write_value(out, field);
            }
            out.push('}');
        }
    }
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '\0'..='\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(ch));
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(text: &str) -> String {
        to_line(&Value::from(text))
    }

    #[test]
    fn control_characters_use_short_or_hex_escapes() {
        let cases = [
            ("\u{0}", "\"\\u0000\""),
            ("\u{1}", "\"\\u0001\""),
            ("\u{2}", "\"\\u0002\""),
            ("\u{3}", "\"\\u0003\""),
            ("\u{4}", "\"\\u0004\""),
            ("\u{5}", "\"\\u0005\""),
            ("\u{6}", "\"\\u0006\""),
            ("\u{7}", "\"\\u0007\""),
            ("\u{8}", "\"\\b\""),
            ("\t", "\"\\t\""),
            ("\n", "\"\\n\""),
            ("\u{b}", "\"\\u000b\""),
            ("\u{c}", "\"\\f\""),
            ("\r", "\"\\r\""),
            ("\u{e}", "\"\\u000e\""),
            ("\u{f}", "\"\\u000f\""),
            ("\u{10}", "\"\\u0010\""),
            ("\u{11}", "\"\\u0011\""),
            ("\u{12}", "\"\\u0012\""),
            ("\u{13}", "\"\\u0013\""),
            ("\u{14}", "\"\\u0014\""),
            ("\u{15}", "\"\\u0015\""),
            ("\u{16}", "\"\\u0016\""),
            ("\u{17}", "\"\\u0017\""),
            ("\u{18}", "\"\\u0018\""),
            ("\u{19}", "\"\\u0019\""),
            ("\u{1a}", "\"\\u001a\""),
            ("\u{1b}", "\"\\u001b\""),
            ("\u{1c}", "\"\\u001c\""),
            ("\u{1d}", "\"\\u001d\""),
            ("\u{1e}", "\"\\u001e\""),
            ("\u{1f}", "\"\\u001f\""),
        ];
        for (input, expected) in cases {
            assert_eq!(encoded(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn quote_and_backslash_are_escaped() {
        assert_eq!(encoded("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(encoded("\\\""), "\"\\\\\\\"\"");
    }

    #[test]
    fn non_ascii_text_passes_through_unescaped() {
        assert_eq!(encoded("café €𝄞"), "\"café €𝄞\"");
    }

    #[test]
    fn object_keeps_insertion_order_and_encodes_each_kind() {
        let value = object([
            ("a", Value::from(1u64)),
            ("b", Value::from(None::<&str>)),
            ("c", Value::from(vec!["x\n"])),
            ("d", Value::from(true)),
            ("e", Value::from(Some("y"))),
            ("f", Value::from(false)),
        ]);
        assert_eq!(
            to_line(&value),
            "{\"a\":1,\"b\":null,\"c\":[\"x\\n\"],\"d\":true,\"e\":\"y\",\"f\":false}"
        );
    }

    #[test]
    fn empty_array_and_object_encode_without_separators() {
        let value = object([("items", Value::Array(Vec::new())), ("fields", object([]))]);
        assert_eq!(to_line(&value), "{\"items\":[],\"fields\":{}}");
    }

    #[test]
    fn object_keys_are_escaped() {
        let value = object([("k\"\\", Value::Null)]);
        assert_eq!(to_line(&value), "{\"k\\\"\\\\\":null}");
    }
}
