//! Zero-copy little-endian binary framing over caller-owned buffers and streams.

use std::io::{ErrorKind, Read, Write};
use std::str;

use crate::error::CrabinaryError;

/// Four-byte magic prefix identifying Crabinary binary IPC streams and manifests.
pub const WIRE_MAGIC: [u8; 4] = *b"CRAB";

/// Current wire encoding version shared by `crabinary` and `crabinary-rustc-1-100`.
pub const WIRE_VERSION: u16 = 1;

/// Default maximum payload length accepted by length-prefixed stream framing (64 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Cursor decoding fixed little-endian values and borrowed slices without heap allocation.
#[derive(Clone, Debug)]
pub struct WireReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> WireReader<'a> {
    /// Creates a reader positioned at byte offset zero.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Returns the unread tail of the input slice.
    #[must_use]
    pub fn remaining(&self) -> &'a [u8] {
        self.bytes.get(self.offset..).unwrap_or(&[])
    }

    /// Returns how many bytes remain unread.
    #[must_use]
    pub const fn remaining_len(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    /// Returns the current byte offset from the start of the buffer.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }

    /// Returns `true` when every input byte has been consumed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    /// Borrows exactly `len` unread bytes and advances the cursor.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than `len` bytes remain or `len` overflows.
    pub fn read_exact_slice(&mut self, len: usize) -> Result<&'a [u8], CrabinaryError> {
        let rest = self.remaining();
        let Some((head, _)) = rest.split_at_checked(len) else {
            return Err(CrabinaryError::WireTruncated {
                needed: len,
                remaining: rest.len(),
            });
        };
        self.offset = self.offset.saturating_add(len);
        Ok(head)
    }

    /// Reads a fixed-size byte array.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than `N` bytes remain.
    pub fn read_array<const N: usize>(&mut self) -> Result<[u8; N], CrabinaryError> {
        let slice = self.read_exact_slice(N)?;
        let mut out = [0_u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    /// Reads a single byte.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] when the buffer is exhausted.
    pub fn read_u8(&mut self) -> Result<u8, CrabinaryError> {
        Ok(self.read_array::<1>()?[0])
    }

    /// Reads a canonical boolean byte (`0` for `false`, `1` for `true`).
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] on EOF or [`CrabinaryError::WireInvalidTag`] for values other than `0` or `1`.
    pub fn read_bool(&mut self) -> Result<bool, CrabinaryError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(CrabinaryError::WireInvalidTag { kind: "bool", tag }),
        }
    }

    /// Reads a little-endian `u16`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 2 bytes remain.
    pub fn read_u16(&mut self) -> Result<u16, CrabinaryError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    /// Reads a little-endian `u32`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 4 bytes remain.
    pub fn read_u32(&mut self) -> Result<u32, CrabinaryError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    /// Reads a little-endian `u64`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 8 bytes remain.
    pub fn read_u64(&mut self) -> Result<u64, CrabinaryError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    /// Reads a little-endian `i32`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 4 bytes remain.
    pub fn read_i32(&mut self) -> Result<i32, CrabinaryError> {
        Ok(i32::from_le_bytes(self.read_array::<4>()?))
    }

    /// Reads a little-endian `i64`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 8 bytes remain.
    pub fn read_i64(&mut self) -> Result<i64, CrabinaryError> {
        Ok(i64::from_le_bytes(self.read_array::<8>()?))
    }

    /// Reads a `u32` element count and converts it to `usize`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] or [`CrabinaryError::WireLengthExceeded`] on narrower targets.
    pub fn read_count(&mut self) -> Result<usize, CrabinaryError> {
        let raw = self.read_u32()?;
        usize::try_from(raw).map_err(|_| CrabinaryError::WireLengthExceeded {
            length: usize::MAX,
            limit: usize::MAX,
        })
    }

    /// Reads a `u32`-prefixed byte slice borrowing directly from the frame.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if the declared slice exceeds remaining bytes.
    pub fn read_bytes(&mut self) -> Result<&'a [u8], CrabinaryError> {
        let len = self.read_count()?;
        self.read_exact_slice(len)
    }

    /// Reads a `u32`-prefixed UTF-8 string slice borrowing directly from the frame.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] or [`CrabinaryError::WireInvalidUtf8`].
    pub fn read_str(&mut self) -> Result<&'a str, CrabinaryError> {
        let bytes = self.read_bytes()?;
        Ok(str::from_utf8(bytes)?)
    }

    /// Reads a tag-prefixed optional byte slice.
    ///
    /// # Errors
    ///
    /// Returns a wire error if the presence tag is invalid or the payload is truncated.
    pub fn read_opt_bytes(&mut self) -> Result<Option<&'a [u8]>, CrabinaryError> {
        if self.read_bool()? {
            Ok(Some(self.read_bytes()?))
        } else {
            Ok(None)
        }
    }

    /// Reads a tag-prefixed optional UTF-8 string slice.
    ///
    /// # Errors
    ///
    /// Returns a wire error if the tag, length, or UTF-8 encoding is invalid.
    pub fn read_opt_str(&mut self) -> Result<Option<&'a str>, CrabinaryError> {
        if self.read_bool()? {
            Ok(Some(self.read_str()?))
        } else {
            Ok(None)
        }
    }

    /// Asserts that no unread bytes remain at the end of a frame.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTrailingBytes`] when unconsumed bytes follow the message.
    pub fn finish(self) -> Result<(), CrabinaryError> {
        let trailing = self.remaining_len();
        if trailing == 0 {
            Ok(())
        } else {
            Err(CrabinaryError::WireTrailingBytes(trailing))
        }
    }
}

/// Encoder appending little-endian values into a caller-owned reusable byte buffer.
#[derive(Debug)]
pub struct WireWriter<'a> {
    buf: &'a mut Vec<u8>,
}

impl<'a> WireWriter<'a> {
    /// Wraps an existing buffer, appending after any bytes already present.
    #[must_use]
    pub fn new(buf: &'a mut Vec<u8>) -> Self {
        Self { buf }
    }

    /// Clears the buffer while keeping its heap capacity and returns a writer over it.
    #[must_use]
    pub fn clear(buf: &'a mut Vec<u8>) -> Self {
        buf.clear();
        Self { buf }
    }

    /// Returns all bytes currently accumulated in the underlying buffer.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.buf.as_slice()
    }

    /// Appends a single byte.
    pub fn write_u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    /// Appends a canonical boolean byte (`0` or `1`).
    pub fn write_bool(&mut self, value: bool) {
        self.buf.push(u8::from(value));
    }

    /// Appends a little-endian `u16`.
    pub fn write_u16(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `u32`.
    pub fn write_u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `u64`.
    pub fn write_u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `i32`.
    pub fn write_i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a little-endian `i64`.
    pub fn write_i64(&mut self, value: i64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends raw unprefixed bytes.
    pub fn write_raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Appends a `usize` encoded as a little-endian `u32`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] when `count > u32::MAX`.
    pub fn write_count(&mut self, count: usize) -> Result<(), CrabinaryError> {
        let encoded = u32::try_from(count).map_err(|_| CrabinaryError::WireLengthExceeded {
            length: count,
            limit: u32::MAX as usize,
        })?;
        self.write_u32(encoded);
        Ok(())
    }

    /// Appends a `u32` byte length followed by the raw slice.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] when `bytes.len() > u32::MAX`.
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CrabinaryError> {
        self.write_count(bytes.len())?;
        self.write_raw(bytes);
        Ok(())
    }

    /// Appends a `u32` byte length followed by UTF-8 bytes.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] when `value.len() > u32::MAX`.
    pub fn write_str(&mut self, value: &str) -> Result<(), CrabinaryError> {
        self.write_bytes(value.as_bytes())
    }

    /// Appends a presence byte followed by the byte slice when `Some`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] when the slice exceeds `u32::MAX`.
    pub fn write_opt_bytes(&mut self, value: Option<&[u8]>) -> Result<(), CrabinaryError> {
        if let Some(bytes) = value {
            self.write_bool(true);
            self.write_bytes(bytes)
        } else {
            self.write_bool(false);
            Ok(())
        }
    }

    /// Appends a presence byte followed by the UTF-8 string when `Some`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] when the string exceeds `u32::MAX`.
    pub fn write_opt_str(&mut self, value: Option<&str>) -> Result<(), CrabinaryError> {
        self.write_opt_bytes(value.map(str::as_bytes))
    }
}

/// Validated zero-copy view over a sequence of `u32`-prefixed UTF-8 strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct StrListView<'a> {
    count: u32,
    bytes: &'a [u8],
}

impl<'a> StrListView<'a> {
    /// Empty string list containing zero entries.
    pub const EMPTY: Self = Self {
        count: 0,
        bytes: &[],
    };

    /// Encodes a slice of string references as a count plus length-prefixed payload bytes.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the list count or any element exceeds `u32::MAX`.
    pub fn encode_slice(items: &[&str], writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_count(items.len())?;
        let mut payload_len: usize = 0;
        for item in items {
            let entry_len =
                item.len()
                    .checked_add(4)
                    .ok_or(CrabinaryError::WireLengthExceeded {
                        length: usize::MAX,
                        limit: u32::MAX as usize,
                    })?;
            payload_len =
                payload_len
                    .checked_add(entry_len)
                    .ok_or(CrabinaryError::WireLengthExceeded {
                        length: usize::MAX,
                        limit: u32::MAX as usize,
                    })?;
        }
        writer.write_count(payload_len)?;
        for item in items {
            writer.write_str(item)?;
        }
        Ok(())
    }

    /// Appends this already-validated view verbatim to `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the payload exceeds `u32::MAX`.
    pub fn encode_into(self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_u32(self.count);
        writer.write_bytes(self.bytes)
    }

    /// Validates all lengths and UTF-8 bytes in a borrowed view without allocating.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'a>) -> Result<Self, CrabinaryError> {
        let count = reader.read_u32()?;
        let bytes = reader.read_bytes()?;
        let mut check = WireReader::new(bytes);
        for _ in 0..count {
            let _ = check.read_str()?;
        }
        check.finish()?;
        Ok(Self { count, bytes })
    }

    /// Builds a validated view from raw length-prefixed UTF-8 bytes and an explicit count.
    ///
    /// # Errors
    ///
    /// Returns a wire error if `bytes` do not hold exactly `count` valid strings.
    pub fn from_raw(count: u32, bytes: &'a [u8]) -> Result<Self, CrabinaryError> {
        let mut check = WireReader::new(bytes);
        for _ in 0..count {
            let _ = check.read_str()?;
        }
        check.finish()?;
        Ok(Self { count, bytes })
    }

    /// Returns the number of strings in the list.
    #[must_use]
    pub const fn len(self) -> usize {
        self.count as usize
    }

    /// Returns `true` when the list holds zero strings.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.count == 0
    }

    /// Returns a zero-allocation iterator yielding each borrowed string in order.
    #[must_use]
    pub const fn iter(self) -> StrListIter<'a> {
        StrListIter {
            reader: WireReader::new(self.bytes),
            remaining: self.count,
        }
    }
}

/// Zero-allocation iterator over a validated [`StrListView`].
#[derive(Clone, Debug)]
pub struct StrListIter<'a> {
    reader: WireReader<'a>,
    remaining: u32,
}

impl<'a> Iterator for StrListIter<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        self.reader.read_str().ok()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.remaining as usize;
        (left, Some(left))
    }
}

impl ExactSizeIterator for StrListIter<'_> {}

/// Writes a single `u32`-length-prefixed payload frame to `writer` and flushes it.
///
/// # Errors
///
/// Returns [`CrabinaryError::WireLengthExceeded`] or [`CrabinaryError::Io`].
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), CrabinaryError> {
    let len = u32::try_from(payload.len()).map_err(|_| CrabinaryError::WireLengthExceeded {
        length: payload.len(),
        limit: u32::MAX as usize,
    })?;
    writer
        .write_all(&len.to_le_bytes())
        .map_err(|err| CrabinaryError::io("write wire frame header", err))?;
    writer
        .write_all(payload)
        .map_err(|err| CrabinaryError::io("write wire frame payload", err))?;
    writer
        .flush()
        .map_err(|err| CrabinaryError::io("flush wire frame", err))
}

/// Reads the next `u32`-length-prefixed frame into `scratch`, reusing its capacity.
///
/// Returns `Ok(None)` only on a clean EOF before the first byte of the header.
///
/// # Errors
///
/// Returns [`CrabinaryError::WireLengthExceeded`] when the declared size exceeds `max_bytes`,
/// or [`CrabinaryError::Io`] on truncated headers, truncated payloads, or stream errors.
pub fn read_frame<'a, R: Read>(
    reader: &mut R,
    scratch: &'a mut Vec<u8>,
    max_bytes: usize,
) -> Result<Option<&'a [u8]>, CrabinaryError> {
    let mut header = [0_u8; 4];
    let mut filled = 0_usize;
    while filled < header.len() {
        let Some(slot) = header.get_mut(filled..) else {
            break;
        };
        match reader.read(slot) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => {
                return Err(CrabinaryError::io(
                    "read wire frame header",
                    std::io::Error::new(ErrorKind::UnexpectedEof, "truncated 4-byte frame header"),
                ));
            }
            Ok(read_now) => filled += read_now,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) => return Err(CrabinaryError::io("read wire frame header", err)),
        }
    }
    let declared = u32::from_le_bytes(header) as usize;
    if declared > max_bytes {
        return Err(CrabinaryError::WireLengthExceeded {
            length: declared,
            limit: max_bytes,
        });
    }
    scratch.resize(declared, 0);
    reader
        .read_exact(scratch.as_mut_slice())
        .map_err(|err| CrabinaryError::io("read wire frame payload", err))?;
    Ok(Some(scratch.as_slice()))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// Property: every scalar uses little-endian byte order and decoded slices borrow the input buffer.
    /// Seam: [`WireWriter`], [`WireReader`], and [`StrListView`].
    /// Oracle: explicit IEEE/little-endian byte sequences (`0x34, 0x12`, `0xef, 0xcd, 0xab, 0x89`) and `as_ptr_range`.
    /// Fault: silent endianness inversion or hidden heap copy during IPC frame decoding.
    /// Probe: flipping `to_le_bytes` to `to_be_bytes` in `write_u16` fails the byte oracle.
    #[test]
    fn scalar_and_slice_round_trip_borrows_input_memory() {
        let mut buf = Vec::new();
        let mut writer = WireWriter::new(&mut buf);
        writer.write_u8(0x7f);
        writer.write_bool(true);
        writer.write_bool(false);
        writer.write_u16(0x1234);
        writer.write_u32(0x89ab_cdef);
        writer.write_u64(0x0123_4567_89ab_cdef);
        writer.write_i32(-42);
        writer.write_i64(-9_000_000_000);
        writer.write_bytes(b"raw\x00bytes").unwrap();
        writer.write_str("a\u{1f600}b").unwrap();
        writer.write_opt_str(Some("present")).unwrap();
        writer.write_opt_str(None).unwrap();
        StrListView::encode_slice(&["alpha", "", "gamma"], &mut writer).unwrap();

        assert_eq!(&buf[3..5], &[0x34, 0x12]);
        assert_eq!(&buf[5..9], &[0xef, 0xcd, 0xab, 0x89]);

        let mut reader = WireReader::new(&buf);
        assert_eq!(reader.read_u8().unwrap(), 0x7f);
        assert!(reader.read_bool().unwrap());
        assert!(!reader.read_bool().unwrap());
        assert_eq!(reader.read_u16().unwrap(), 0x1234);
        assert_eq!(reader.read_u32().unwrap(), 0x89ab_cdef);
        assert_eq!(reader.read_u64().unwrap(), 0x0123_4567_89ab_cdef);
        assert_eq!(reader.read_i32().unwrap(), -42);
        assert_eq!(reader.read_i64().unwrap(), -9_000_000_000);
        let borrowed_bytes = reader.read_bytes().unwrap();
        assert_eq!(borrowed_bytes, b"raw\x00bytes");
        assert!(buf.as_ptr_range().contains(&borrowed_bytes.as_ptr()));
        let borrowed_str = reader.read_str().unwrap();
        assert_eq!(borrowed_str, "a\u{1f600}b");
        assert!(buf.as_ptr_range().contains(&borrowed_str.as_ptr()));
        assert_eq!(reader.read_opt_str().unwrap(), Some("present"));
        assert_eq!(reader.read_opt_str().unwrap(), None);
        let list = StrListView::decode(&mut reader).unwrap();
        let collected: Vec<&str> = list.iter().collect();
        assert_eq!(collected, vec!["alpha", "", "gamma"]);
        assert!(reader.is_empty());
        reader.finish().unwrap();
    }

    /// Property: non-canonical booleans, overflow lengths, invalid UTF-8, and trailing bytes fail closed.
    /// Seam: [`WireReader`] and [`StrListView::from_raw`].
    /// Oracle: binary framing contract rejecting every non-canonical or incomplete byte sequence.
    /// Fault: accepting corrupt IPC payloads or panicking on crafted length prefixes.
    /// Probe: treating any nonzero byte as `true` in `read_bool` breaks the `2` case.
    #[test]
    fn rejects_invalid_bool_truncation_overflow_utf8_and_trailing_bytes() {
        let mut bad_bool = WireReader::new(&[2]);
        assert!(matches!(
            bad_bool.read_bool(),
            Err(CrabinaryError::WireInvalidTag {
                kind: "bool",
                tag: 2
            })
        ));

        let mut huge_len = WireReader::new(&[0xff, 0xff, 0xff, 0xff, 1, 2]);
        assert!(matches!(
            huge_len.read_bytes(),
            Err(CrabinaryError::WireTruncated { .. })
        ));
        assert!(matches!(
            huge_len.read_exact_slice(usize::MAX),
            Err(CrabinaryError::WireTruncated { .. })
        ));

        let mut bad_utf8 = WireReader::new(&[2, 0, 0, 0, 0xff, 0xfe]);
        assert!(matches!(
            bad_utf8.read_str(),
            Err(CrabinaryError::WireInvalidUtf8(_))
        ));

        let mut trailing = WireReader::new(&[1, 2]);
        assert_eq!(trailing.read_u8().unwrap(), 1);
        assert!(matches!(
            trailing.finish(),
            Err(CrabinaryError::WireTrailingBytes(1))
        ));
        assert!(StrListView::from_raw(0, &[0x00]).is_err());
    }

    /// Property: framed reads reuse caller capacity, yield `None` on clean EOF, and reject oversized headers.
    /// Seam: [`write_frame`] and [`read_frame`].
    /// Oracle: `SPEC.md` Section 7.2 framing boundary (clean EOF vs truncated header vs cap violation).
    /// Fault: unbounded allocation on a damaged length prefix or hidden per-frame reallocation.
    /// Probe: removing the `declared > max_bytes` check breaks the oversized-header assertion.
    #[test]
    fn stream_framing_handles_eof_reuses_scratch_and_enforces_limit() {
        let mut stream = Vec::new();
        write_frame(&mut stream, b"first").unwrap();
        write_frame(&mut stream, b"second-longer").unwrap();

        let mut cursor = Cursor::new(&stream);
        let mut scratch = Vec::with_capacity(64);
        let initial_cap = scratch.capacity();
        assert_eq!(
            read_frame(&mut cursor, &mut scratch, 1024).unwrap(),
            Some(&b"first"[..])
        );
        assert_eq!(
            read_frame(&mut cursor, &mut scratch, 1024).unwrap(),
            Some(&b"second-longer"[..])
        );
        assert_eq!(scratch.capacity(), initial_cap);
        assert_eq!(read_frame(&mut cursor, &mut scratch, 1024).unwrap(), None);

        let mut truncated_header = Cursor::new(&[1_u8, 0]);
        assert!(read_frame(&mut truncated_header, &mut scratch, 1024).is_err());

        let mut oversized = Vec::new();
        oversized.extend_from_slice(&500_u32.to_le_bytes());
        let mut oversized_cursor = Cursor::new(&oversized);
        assert!(matches!(
            read_frame(&mut oversized_cursor, &mut scratch, 64),
            Err(CrabinaryError::WireLengthExceeded {
                length: 500,
                limit: 64
            })
        ));
    }
}
