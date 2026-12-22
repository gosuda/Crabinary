use std::fmt::Write as _;
use std::io::{BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};

use sonic_rs::{JsonValueTrait, Value, json};

use super::lifecycle::Id;
use crate::error::CrabinaryError;
use crate::syntax::{Change, Document, LineIndex};
use crate::wire::DEFAULT_MAX_FRAME_BYTES;

pub(super) fn read_message(input: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut length = None;
    let mut header = input.take(8192);
    loop {
        bytes.clear();
        header.read_until(b'\n', &mut bytes).ok()?;
        let line = bytes.strip_suffix(b"\r\n")?;
        if line.is_empty() {
            break;
        }
        if !line.is_ascii() {
            return None;
        }
        let (key, value) = std::str::from_utf8(line).ok()?.split_once(':')?;
        if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || key.is_empty() {
            return None;
        }
        if key.eq_ignore_ascii_case("Content-Length") {
            let value = value.trim();
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            length = Some(value.parse::<usize>().ok()?);
        }
    }
    let length = length.filter(|&n| n <= DEFAULT_MAX_FRAME_BYTES)?;
    bytes.resize(length, 0);
    input.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

pub(super) fn send(out: &mut impl Write, value: &Value) -> Result<(), CrabinaryError> {
    let body = sonic_rs::to_vec(value).map_err(|_| error(-32_603, "invalid response"))?;
    write!(out, "Content-Length: {}\r\n\r\n", body.len())
        .and_then(|()| out.write_all(&body))
        .and_then(|()| out.flush())
        .map_err(|e| CrabinaryError::io("write LSP response", e))
}

pub(super) fn error(code: i32, message: &'static str) -> CrabinaryError {
    CrabinaryError::Protocol {
        code,
        message: message.into(),
    }
}

pub(super) fn invalid() -> CrabinaryError {
    error(-32_602, "invalid document or parameters")
}

pub(super) fn reply(id: Option<&Id>, result: Result<Value, CrabinaryError>) -> Value {
    match result {
        Ok(value) => json!({"jsonrpc":"2.0", "id":id, "result":value}),
        Err(err) => {
            let (code, message) = match &err {
                CrabinaryError::Protocol { code, message } => (*code, message.as_str()),
                CrabinaryError::Cancelled => (-32_800, "request cancelled"),
                _ => (
                    -32_803,
                    "analysis incomplete; retry after refreshing inputs",
                ),
            };
            json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
        }
    }
}

pub(super) fn path(uri: &Value) -> Result<String, CrabinaryError> {
    let raw = uri
        .as_str()
        .and_then(|s| s.strip_prefix("file://"))
        .ok_or_else(invalid)?;
    let raw = raw.strip_prefix("localhost").unwrap_or(raw);
    if !raw.starts_with('/') || raw.contains(['?', '#']) {
        return Err(invalid());
    }
    let mut decoded = Vec::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(b) = bytes.next() {
        let byte = if b == b'%' {
            let hex = [
                bytes.next().ok_or_else(invalid)?,
                bytes.next().ok_or_else(invalid)?,
            ];
            u8::from_str_radix(std::str::from_utf8(&hex).map_err(|_| invalid())?, 16)
                .map_err(|_| invalid())?
        } else {
            b
        };
        if byte == 0 {
            return Err(invalid());
        }
        decoded.push(byte);
    }
    let path = String::from_utf8(decoded).map_err(|_| invalid())?;
    if Path::new(&path)
        .components()
        .any(|c| c == Component::ParentDir)
    {
        return Err(invalid());
    }
    let mut normalized = String::with_capacity(path.len());
    for segment in path.split('/') {
        if !segment.is_empty() && segment != "." {
            normalized.push('/');
            normalized.push_str(segment);
        }
    }
    if normalized.is_empty() {
        normalized.push('/');
    }
    Ok(normalized)
}

pub(super) fn uri(file: &str) -> String {
    let mut result = String::from("file://");
    for byte in file.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
}

pub(super) fn resolve_document(path: &Path) -> Option<PathBuf> {
    match path.canonicalize() {
        Ok(resolved) => return Some(resolved),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
        _ => return None,
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Some(parent.canonicalize().ok()?.join(path.file_name()?))
}

pub(super) fn resolve_overlay_read(path: &Path) -> Option<PathBuf> {
    if let Some(resolved) = resolve_document(path) {
        return Some(resolved);
    }
    let mut link = path.to_owned();
    for _ in 0..40 {
        let next = link.read_link().ok()?;
        link = link.parent()?.join(next);
        if let Some(resolved) = resolve_document(&link) {
            return Some(resolved);
        }
    }
    None
}

pub(super) fn contained(root: impl AsRef<Path>, path: impl AsRef<Path>) -> bool {
    let Ok(root) = root.as_ref().canonicalize() else {
        return false;
    };
    resolve_document(path.as_ref()).is_some_and(|path| path.starts_with(root))
}

fn position(pos: &Value) -> Result<(u32, u32), CrabinaryError> {
    let number = |v: &Value| {
        v.as_u64()
            .filter(|&n| n <= 0x7fff_ffff)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(invalid)
    };
    Ok((number(&pos["line"])?, number(&pos["character"])?))
}

pub(super) fn change(item: &Value) -> Result<Change<'_>, CrabinaryError> {
    let range = item
        .get("range")
        .map(|range| -> Result<_, CrabinaryError> {
            Ok(position(&range["start"])?..position(&range["end"])?)
        })
        .transpose()?;
    Ok(Change {
        range,
        text: item["text"].as_str().ok_or_else(invalid)?,
    })
}

pub(super) fn offset(doc: &Document, pos: &Value) -> Result<u32, CrabinaryError> {
    let (line, col) = position(pos)?;
    doc.index
        .byte_offset(doc.overlay.text(), line, col)
        .ok_or_else(invalid)
}

pub(super) fn offsets(doc: &Document, region: &Value) -> Result<(u32, u32), CrabinaryError> {
    let start = position(&region["start"])?;
    let end = position(&region["end"])?;
    if start > end {
        return Err(invalid());
    }
    let byte = |(line, col)| {
        doc.index
            .byte_offset(doc.overlay.text(), line, col)
            .ok_or_else(invalid)
    };
    Ok((byte(start)?, byte(end)?))
}

pub(super) fn range(
    index: &LineIndex,
    text: &str,
    start: u32,
    end: u32,
) -> Result<Value, CrabinaryError> {
    if start > end {
        return Err(invalid());
    }
    let point = |byte| {
        let (line, character) = index.utf16_position(text, byte).ok_or_else(invalid)?;
        Ok::<_, CrabinaryError>(json!({"line":line,"character":character}))
    };
    Ok(json!({"start":point(start)?,"end":point(end)?}))
}
