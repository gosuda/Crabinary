use super::{Change, MAX_TEXT, invalid_change};
use crate::error::CrabinaryError;

/// Line starts in the original UTF-8 buffer, including the empty line after a terminator.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineIndex {
    starts: Vec<u32>,
}

/// Indexes the borrowed text without retaining or copying it.
///
/// # Errors
/// Returns an error if a byte offset would exceed `u32`.
pub fn build_line_index(text: &str) -> Result<LineIndex, CrabinaryError> {
    let mut index = LineIndex::default();
    index.rebuild(text)?;
    Ok(index)
}

impl LineIndex {
    /// Number of addressable lines.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        self.starts.len()
    }

    pub(super) fn rebuild(&mut self, text: &str) -> Result<(), CrabinaryError> {
        let length = u32::try_from(text.len()).map_err(|_| CrabinaryError::WireLengthExceeded {
            length: text.len(),
            limit: u32::MAX as usize,
        })?;
        self.starts.clear();
        self.starts.push(0);
        let bytes = text.as_bytes();
        for (offset, &byte) in (1..=length).zip(bytes) {
            if byte == b'\n' || (byte == b'\r' && bytes.get(offset as usize) != Some(&b'\n')) {
                self.starts.push(offset);
            }
        }
        Ok(())
    }

    /// Maps a zero-based UTF-16 position in the indexed text, clamping beyond line end.
    /// Missing lines and positions inside surrogate pairs are invalid.
    #[must_use]
    pub fn byte_offset(&self, text: &str, line: u32, character: u32) -> Option<u32> {
        let line = line as usize;
        let start = *self.starts.get(line)?;
        let end = self
            .starts
            .get(line + 1)
            .map_or(text.len(), |end| *end as usize);
        let content = text
            .get(start as usize..end)?
            .trim_end_matches(['\r', '\n']);
        let mut remaining = character as usize;
        let prefix = content.as_bytes().get(..remaining.min(content.len()))?;
        if prefix.is_ascii() {
            return start.checked_add(u32::try_from(prefix.len()).ok()?);
        }
        let mut offset = start;
        for ch in content.chars() {
            if remaining == 0 {
                break;
            }
            remaining = remaining.checked_sub(ch.len_utf16())?;
            offset = offset.checked_add(u32::try_from(ch.len_utf8()).ok()?)?;
        }
        Some(offset)
    }

    /// Returns the zero-based UTF-16 line and column for an original byte boundary.
    /// Rejects offsets inside UTF-8 scalars or CRLF pairs.
    #[must_use]
    pub fn utf16_position(&self, text: &str, byte: u32) -> Option<(u32, u32)> {
        let line = self
            .starts
            .partition_point(|&start| start <= byte)
            .checked_sub(1)?;
        let prefix = text.get(*self.starts.get(line)? as usize..byte as usize)?;
        if prefix.ends_with('\r') && text.as_bytes().get(byte as usize) == Some(&b'\n') {
            return None;
        }
        let units = if prefix.is_ascii() {
            prefix.len()
        } else {
            prefix.encode_utf16().count()
        };
        Some((u32::try_from(line).ok()?, u32::try_from(units).ok()?))
    }
}

const BLOCK: usize = 4096;
const MAX_BLOCK_VISITS: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Block {
    text: String,
    index: LineIndex,
    end: (u32, u32),
}

impl Block {
    fn reindex(&mut self) -> Result<(), CrabinaryError> {
        self.index.rebuild(&self.text)?;
        let len = u32::try_from(self.text.len()).map_err(|_| invalid_change())?;
        self.end = self
            .index
            .utf16_position(&self.text, len)
            .ok_or_else(invalid_change)?;
        Ok(())
    }
}

fn blocks(
    mut text: &str,
    checkpoint: &mut impl FnMut() -> Result<(), CrabinaryError>,
) -> Result<Vec<Block>, CrabinaryError> {
    let mut result = Vec::new();
    loop {
        checkpoint()?;
        let mut split = text.len();
        if split > 2 * BLOCK {
            split = text.floor_char_boundary(BLOCK);
            if text.as_bytes()[split - 1..].starts_with(b"\r\n") {
                split += 1;
            }
        }
        let (head, rest) = text.split_at(split);
        let mut block = Block {
            text: head.to_owned(),
            ..Block::default()
        };
        block.reindex()?;
        result.push(block);
        if rest.is_empty() {
            return Ok(result);
        }
        text = rest;
    }
}

fn locate(
    parts: &[Block],
    (mut line, mut column): (u32, u32),
) -> Result<(usize, usize), CrabinaryError> {
    for (i, block) in parts.iter().enumerate() {
        if (line, column) <= block.end || (line == block.end.0 && i + 1 == parts.len()) {
            let byte = block
                .index
                .byte_offset(&block.text, line, column)
                .ok_or_else(invalid_change)?;
            return Ok((i, byte as usize));
        }
        line -= block.end.0;
        if line == 0 {
            column -= block.end.1;
        }
    }
    Err(invalid_change())
}

fn start_edge(parts: &[Block], position: (u32, u32)) -> Result<(usize, usize), CrabinaryError> {
    let (first, start) = locate(parts, position)?;
    if start == 0 && first > 0 && parts[first - 1].text.ends_with('\r') {
        return Ok((first - 1, parts[first - 1].text.len()));
    }
    Ok((first, start))
}

fn end_edge(parts: &[Block], position: (u32, u32)) -> Result<(usize, usize), CrabinaryError> {
    let (last, end) = locate(parts, position)?;
    if end == parts[last].text.len()
        && parts
            .get(last + 1)
            .is_some_and(|next| next.text.starts_with('\n'))
    {
        return Ok((last + 1, 0));
    }
    Ok((last, end))
}

fn replace(
    parts: &mut Vec<Block>,
    len: &mut usize,
    change: &Change<'_>,
    checkpoint: &mut impl FnMut() -> Result<(), CrabinaryError>,
) -> Result<(), CrabinaryError> {
    let Some(range) = &change.range else {
        *parts = blocks(change.text, checkpoint)?;
        *len = change.text.len();
        return Ok(());
    };
    if range.start > range.end {
        return Err(invalid_change());
    }
    let (first, start) = start_edge(parts, range.start)?;
    let (last, end) = end_edge(parts, range.end)?;
    let replaced: usize = parts[first..=last].iter().map(|b| b.text.len()).sum();
    let suffix = &parts[last].text[end..];
    let size = start + change.text.len() + suffix.len();
    *len = *len - replaced + size;
    if *len > MAX_TEXT {
        return Err(invalid_change());
    }
    if first == last && size <= 2 * BLOCK {
        let block = &mut parts[first];
        block.text.replace_range(start..end, change.text);
        return block.reindex();
    }
    let mut joined = String::with_capacity(size);
    joined.push_str(&parts[first].text[..start]);
    joined.push_str(change.text);
    joined.push_str(suffix);
    parts.splice(first..=last, blocks(&joined, checkpoint)?);
    Ok(())
}

pub(super) fn apply_changes(
    original: &str,
    changes: &[Change<'_>],
    checkpoint: &mut impl FnMut() -> Result<(), CrabinaryError>,
) -> Result<(String, LineIndex), CrabinaryError> {
    let mut parts = Vec::new();
    let mut len = original.len();
    let mut input = MAX_TEXT;
    let mut visits = MAX_BLOCK_VISITS;
    if changes[0].range.is_some() {
        parts = blocks(original, checkpoint)?;
    }
    for change in changes {
        checkpoint()?;
        input = input
            .checked_sub(change.text.len())
            .ok_or_else(invalid_change)?;
        visits = visits.checked_sub(parts.len()).ok_or_else(invalid_change)?;
        replace(&mut parts, &mut len, change, checkpoint)?;
    }
    if parts.len() == 1 {
        let block = parts.remove(0);
        return Ok((block.text, block.index));
    }
    let mut text = String::with_capacity(len);
    let lines = 1 + parts
        .iter()
        .map(|block| block.end.0 as usize)
        .sum::<usize>();
    let mut starts = Vec::with_capacity(lines);
    starts.push(0);
    for block in parts {
        checkpoint()?;
        let base = u32::try_from(text.len()).map_err(|_| invalid_change())?;
        starts.extend(block.index.starts[1..].iter().map(|offset| base + offset));
        text.push_str(&block.text);
    }
    Ok((text, LineIndex { starts }))
}
