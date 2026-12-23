//! Canonical JSON: the bytes of `jq -jcS .` (D53).

use serde::Serialize;
use serde::de::DeserializeOwned;
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};

use crate::digest::Digest;

/// A failure to write or read canonical JSON.
#[derive(Debug)]
pub enum CanonicalError {
    /// The value or the bytes are not JSON of the expected shape.
    Json(sonic_rs::Error),
    /// The value holds a number that is not an integer.
    Number,
    /// The bytes are not the canonical form of the value they hold.
    NotCanonical,
}

impl std::fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CanonicalError::Json(error) => write!(f, "invalid JSON: {error}"),
            CanonicalError::Number => f.write_str("number is not an integer"),
            CanonicalError::NotCanonical => f.write_str("JSON is not canonical"),
        }
    }
}

impl std::error::Error for CanonicalError {}

impl From<sonic_rs::Error> for CanonicalError {
    fn from(error: sonic_rs::Error) -> Self {
        CanonicalError::Json(error)
    }
}

/// Returns the canonical bytes of `value`, without a line feed.
///
/// # Errors
///
/// The value is not serializable or holds a non-integer number.
pub fn to_vec<T: Serialize>(value: &T) -> Result<Vec<u8>, CanonicalError> {
    let value = sonic_rs::to_value(value)?;
    let mut out = Vec::new();
    write_value(&value, &mut out)?;
    Ok(out)
}

/// Returns one JSON line: the canonical bytes and exactly one line feed.
///
/// # Errors
///
/// The value is not serializable or holds a non-integer number.
pub fn to_line<T: Serialize>(value: &T) -> Result<Vec<u8>, CanonicalError> {
    let mut out = to_vec(value)?;
    out.push(b'\n');
    Ok(out)
}

/// The digest of the canonical form of the JSON value in `bytes`, which may
/// be written in any form.
///
/// # Errors
///
/// The bytes are not JSON or hold a non-integer number.
pub fn digest_json(bytes: &[u8]) -> Result<Digest, CanonicalError> {
    let value: Value = sonic_rs::from_slice(bytes)?;
    Ok(Digest::of(&to_vec(&value)?))
}

/// Parses `bytes`, which must be the canonical bytes of the result.
///
/// # Errors
///
/// The bytes are not the canonical JSON of a `T`.
pub fn from_slice<T: Serialize + DeserializeOwned>(bytes: &[u8]) -> Result<T, CanonicalError> {
    let value: T = sonic_rs::from_slice(bytes)?;
    if to_vec(&value)? != bytes {
        return Err(CanonicalError::NotCanonical);
    }
    Ok(value)
}

fn write_value(value: &Value, out: &mut Vec<u8>) -> Result<(), CanonicalError> {
    if let Some(object) = value.as_object() {
        let mut entries: Vec<(&str, &Value)> = object.iter().collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        return write_object(&entries, out);
    }
    if let Some(array) = value.as_array() {
        return write_array(array, out);
    }
    if let Some(text) = value.as_str() {
        return write_string(text, out);
    }
    if value.is_number() && !(value.is_u64() || value.is_i64()) {
        return Err(CanonicalError::Number);
    }
    out.extend_from_slice(&sonic_rs::to_vec(value)?);
    Ok(())
}

fn write_object(entries: &[(&str, &Value)], out: &mut Vec<u8>) -> Result<(), CanonicalError> {
    out.push(b'{');
    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_string(key, out)?;
        out.push(b':');
        write_value(value, out)?;
    }
    out.push(b'}');
    Ok(())
}

fn write_array(items: &[Value], out: &mut Vec<u8>) -> Result<(), CanonicalError> {
    out.push(b'[');
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_value(item, out)?;
    }
    out.push(b']');
    Ok(())
}

/// `sonic-rs` writes U+007F raw, so it is escaped here.
fn write_string(text: &str, out: &mut Vec<u8>) -> Result<(), CanonicalError> {
    let encoded = sonic_rs::to_string(text)?;
    for (index, part) in encoded.split('\u{7f}').enumerate() {
        if index > 0 {
            out.extend_from_slice(b"\\u007f");
        }
        out.extend_from_slice(part.as_bytes());
    }
    Ok(())
}
