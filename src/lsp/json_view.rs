use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

pub(crate) fn parse(text: &str) -> Result<Json, String> {
    sonic_rs::from_str::<Value>(text)
        .map(|value| from_value(&value))
        .map_err(|err| err.to_string())
}

pub(crate) fn to_string(value: &Json) -> String {
    sonic_rs::to_string(value).expect("Json serializes to a JSON document")
}

fn from_value(value: &Value) -> Json {
    if value.is_null() {
        return Json::Null;
    }
    if let Some(flag) = value.as_bool() {
        return Json::Bool(flag);
    }
    if let Some(number) = value.as_i64() {
        return Json::Int(number);
    }
    if let Some(number) = value.as_u64() {
        return Json::UInt(number);
    }
    if let Some(number) = value.as_f64() {
        return Json::Float(number);
    }
    if let Some(text) = value.as_str() {
        return Json::Str(text.to_owned());
    }
    if let Some(items) = value.as_array() {
        return Json::Array(items.iter().map(from_value).collect());
    }
    value.as_object().map_or(Json::Null, |object| {
        Json::Object(
            object
                .iter()
                .map(|(name, item)| (name.to_owned(), from_value(item)))
                .collect(),
        )
    })
}

impl serde::Serialize for Json {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(flag) => serializer.serialize_bool(*flag),
            Self::Int(number) => serializer.serialize_i64(*number),
            Self::UInt(number) => serializer.serialize_u64(*number),
            Self::Float(number) => serializer.serialize_f64(*number),
            Self::Str(text) => serializer.serialize_str(text),
            Self::Array(items) => serializer.collect_seq(items),
            Self::Object(fields) => {
                serializer.collect_map(fields.iter().map(|(name, value)| (name, value)))
            }
        }
    }
}

impl Json {
    pub(crate) fn object<const N: usize>(fields: [(&str, Json); N]) -> Json {
        Json::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        )
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(name, _)| name.as_str() == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(text) => Some(text.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(number) => Some(*number),
            Self::UInt(number) => i64::try_from(*number).ok(),
            _ => None,
        }
    }

    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::UInt(number) => Some(*number),
            Self::Int(number) => u64::try_from(*number).ok(),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

impl From<&str> for Json {
    fn from(text: &str) -> Self {
        Json::Str(text.to_owned())
    }
}

impl From<String> for Json {
    fn from(text: String) -> Self {
        Json::Str(text)
    }
}

impl From<bool> for Json {
    fn from(flag: bool) -> Self {
        Json::Bool(flag)
    }
}

impl From<i64> for Json {
    fn from(number: i64) -> Self {
        Json::Int(number)
    }
}

impl From<u64> for Json {
    fn from(number: u64) -> Self {
        Json::UInt(number)
    }
}

impl From<Vec<Json>> for Json {
    fn from(items: Vec<Json>) -> Self {
        Json::Array(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_objects_round_trip_compact() {
        let text = r#"{"id":7,"params":{"items":[{"name":"a","tags":[]},{"name":"b","flag":false,"none":null}],"depth":{"x":{"y":[1,[2,[3]]]}}}}"#;
        let value = parse(text).expect("valid JSON");
        let items = value
            .get("params")
            .and_then(|params| params.get("items"))
            .and_then(Json::as_array);
        assert_eq!(items.map(<[Json]>::len), Some(2));
        assert_eq!(to_string(&value), text);
        assert_eq!(parse(&to_string(&value)), Ok(value));
    }

    #[test]
    fn strings_round_trip_escapes_and_unicode() {
        let text = r#"{"s":"quote \" slash \\ solidus \/ nl \n tab \t ctl \u0001 é 😀 pair \ud83d\ude00"}"#;
        let value = parse(text).expect("valid JSON");
        let expected = "quote \" slash \\ solidus / nl \n tab \t ctl \u{1} é 😀 pair 😀";
        assert_eq!(value.get("s").and_then(Json::as_str), Some(expected));
        assert_eq!(parse(&to_string(&value)), Ok(value));
    }

    #[test]
    fn control_characters_are_escaped_on_output() {
        let value = Json::object([("k", Json::from("a\u{7}b\nc"))]);
        let encoded = to_string(&value);
        assert!(!encoded.contains('\u{7}'));
        assert!(!encoded.contains('\n'));
        assert_eq!(parse(&encoded), Ok(value));
    }

    #[test]
    fn large_unsigned_and_negative_integers_keep_exact_values() {
        let text = r#"{"max":18446744073709551615,"min":-9223372036854775808,"top":9223372036854775807,"small":-1}"#;
        let value = parse(text).expect("valid JSON");
        assert_eq!(value.get("max").and_then(Json::as_u64), Some(u64::MAX));
        assert_eq!(value.get("max").and_then(Json::as_i64), None);
        assert_eq!(value.get("min").and_then(Json::as_i64), Some(i64::MIN));
        assert_eq!(value.get("min").and_then(Json::as_u64), None);
        assert_eq!(value.get("top").and_then(Json::as_i64), Some(i64::MAX));
        assert_eq!(value.get("small").and_then(Json::as_u64), None);
        assert_eq!(to_string(&value), text);
    }

    #[test]
    fn object_keeps_insertion_order_and_first_match_wins() {
        let value = Json::object([
            ("k", Json::from(1i64)),
            ("z", Json::from("x")),
            ("k", Json::from(2u64)),
        ]);
        assert_eq!(value.get("k"), Some(&Json::Int(1)));
        assert_eq!(to_string(&value), r#"{"k":1,"z":"x","k":2}"#);
    }

    #[test]
    fn floats_keep_their_kind_on_round_trip() {
        let value = parse("[1.0,2.5]").expect("valid JSON");
        let items = value.as_array().expect("array");
        assert_eq!(items[0], Json::Float(1.0));
        assert_eq!(parse(&to_string(&value)), Ok(value));
    }

    #[test]
    fn non_finite_floats_serialize_as_null() {
        assert_eq!(to_string(&Json::Float(f64::NAN)), "null");
        assert_eq!(to_string(&Json::Float(f64::INFINITY)), "null");
    }

    #[test]
    fn accessors_return_none_on_type_mismatch() {
        let text = Json::from("7");
        assert_eq!(text.as_i64(), None);
        assert_eq!(text.as_u64(), None);
        assert_eq!(text.as_bool(), None);
        assert_eq!(text.as_array(), None);
        assert_eq!(text.get("a"), None);
        assert!(!text.is_null());

        let negative = Json::from(-1i64);
        assert_eq!(negative.as_u64(), None);
        assert_eq!(negative.as_str(), None);

        let fraction = Json::Float(1.5);
        assert_eq!(fraction.as_i64(), None);
        assert_eq!(fraction.as_u64(), None);

        assert!(Json::Null.is_null());
        assert_eq!(Json::Null.as_str(), None);
        assert_eq!(Json::from(true).as_i64(), None);
        assert_eq!(Json::from(true).as_bool(), Some(true));

        let array = Json::from(vec![Json::from(true)]);
        assert_eq!(array.get("0"), None);
        assert_eq!(array.as_array().map(<[Json]>::len), Some(1));

        let object = Json::object([("a", Json::from(1u64))]);
        assert_eq!(object.get("missing"), None);
        assert_eq!(object.as_array(), None);
    }

    #[test]
    fn malformed_input_is_rejected() {
        assert!(parse("{").is_err());
        assert!(parse("[1,]").is_err());
        assert!(parse("").is_err());
    }
}
