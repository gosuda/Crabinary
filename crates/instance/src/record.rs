//! The unverified and verified instance and its canonical bytes.
//!
//! Instance bytes are a header, the pin and the canonical bytes of the body and
//! its ABI records. Each value has one byte form.

use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::abi::AbiRecords;
use crate::body::Body;
use crate::verify::{VerifyError, verify};
use crate::wire::{Reader, Wire};

/// The header of instance bytes: a magic number and the format version.
const HEADER: &[u8] = b"CRABB5\x00\x02";

/// A producer's instance before [`verify`](crate::verify::verify).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawInstance {
    /// The pin that produced it.
    pub pin: Pin,
    /// The instance body.
    pub body: Body,
    /// The call ABI records that the body names.
    pub abis: AbiRecords,
}

impl RawInstance {
    /// The instance bytes, for example a generator callback request.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        encode_parts(&self.body, &self.abis, self.pin).0
    }

    /// Parses instance bytes without verification.
    ///
    /// # Errors
    ///
    /// The bytes are not the canonical form of an instance.
    pub fn decode(bytes: &[u8]) -> Result<RawInstance, DecodeError> {
        let mut reader = Reader::new(bytes);
        if reader.take(HEADER.len())? != HEADER {
            return Err(DecodeError::Header);
        }
        let pin = String::decode(&mut reader)?;
        let pin = Digest::from_hex(&pin).map_err(|_| DecodeError::Digest)?;
        let instance = RawInstance {
            pin: Pin::new(pin),
            body: Body::decode(&mut reader)?,
            abis: AbiRecords::decode(&mut reader)?,
        };
        reader.finish()?;
        Ok(instance)
    }
}

/// A verified instance body. [`verify`](crate::verify::verify) is the one
/// constructor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceBody(Body);

impl InstanceBody {
    pub(crate) fn verified(body: Body) -> InstanceBody {
        InstanceBody(body)
    }

    /// Read access; a changed body needs verification again.
    #[must_use]
    pub fn body(&self) -> &Body {
        &self.0
    }

    /// The body, for a transform whose output must be verified again.
    #[must_use]
    pub fn into_body(self) -> Body {
        self.0
    }
}

/// The instance bytes of a verified instance, for a store record.
#[must_use]
pub fn encode(body: &InstanceBody, abis: &AbiRecords, pin: Pin) -> Vec<u8> {
    encode_parts(body.body(), abis, pin).0
}

/// Parses and verifies instance bytes made under `pin`.
///
/// # Errors
///
/// The bytes are not canonical instance bytes, or the instance does not verify.
pub fn decode(bytes: &[u8], pin: &Pin) -> Result<(InstanceBody, AbiRecords), DecodeError> {
    verify(RawInstance::decode(bytes)?, pin).map_err(DecodeError::Verify)
}

/// The canonical bytes of the body and its ABI records.
pub(crate) fn canonical_bytes(body: &Body, abis: &AbiRecords, out: &mut Vec<u8>) {
    body.encode(out);
    abis.encode(out);
}

/// Returns the frame and the offset of the body and ABI bytes covered by the key.
pub(crate) fn encode_parts(body: &Body, abis: &AbiRecords, pin: Pin) -> (Vec<u8>, usize) {
    let mut out = HEADER.to_vec();
    pin.digest().to_hex().encode(&mut out);
    let body_start = out.len();
    canonical_bytes(body, abis, &mut out);
    (out, body_start)
}

/// Bytes that are not an instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The header is not the instance header of this format version.
    Header,
    /// The bytes end early.
    Truncated,
    /// Bytes follow the instance.
    Trailing,
    /// An unknown tag.
    Tag,
    /// A string is not UTF-8.
    Utf8,
    /// The pin is not a digest.
    Digest,
    /// The instance does not verify.
    Verify(VerifyError),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Verify(error) => write!(f, "instance does not verify: {error}"),
            other => write!(f, "invalid instance bytes: {other:?}"),
        }
    }
}

impl std::error::Error for DecodeError {}
