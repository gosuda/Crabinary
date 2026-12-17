//! Zero-copy source indexing, `UTF-16` position mapping, and syntax helpers (`SPEC.md` 7.2).

use crate::error::CrabinaryError;

/// Compact byte-offset index mapping lines between UTF-8 bytes and `UTF-16` code units.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    /// Returns the number of indexed lines.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        self.line_starts.len()
    }
}

/// Builds a [`LineIndex`] covering `text`.
///
/// # Errors
///
/// Returns [`CrabinaryError::Unimplemented`] until Wave 2 implements syntax indexing.
pub fn build_line_index(_text: &str) -> Result<LineIndex, CrabinaryError> {
    Err(CrabinaryError::Unimplemented("syntax::build_line_index"))
}
