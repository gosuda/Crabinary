//! Generation options and the instance key (S1 task 9).

use receipt::canonical::{self, CanonicalError};
use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::abi::AbiRecords;
use crate::record::{InstanceBody, canonical_bytes, encode_parts};

/// The options of one `generate` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Whether to write line tables (debug level above 0).
    pub debug_lines: bool,
    /// Whether to set the Cranelift `enable_verifier` setting.
    pub enable_verifier: bool,
    /// The optimization level.
    pub opt_level: OptLevel,
    /// Whether to set the Cranelift `regalloc_checker` setting.
    pub regalloc_checker: bool,
}

/// The Cranelift `opt_level`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptLevel {
    /// `none`.
    None,
    /// `speed`.
    Speed,
}

impl OptLevel {
    /// The setting value.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            OptLevel::None => "none",
            OptLevel::Speed => "speed",
        }
    }
}

/// The key of one generated code record: the SHA-256 of the canonical JSON of
/// the body digest, the generator version, the options and the pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceKey(Digest);

impl InstanceKey {
    /// The key of these inputs.
    ///
    /// # Errors
    ///
    /// The canonical JSON writer of `receipt` rejects the key object.
    pub fn new(inputs: &KeyInputs<'_>) -> Result<InstanceKey, CanonicalError> {
        let mut bytes = Vec::new();
        canonical_bytes(inputs.body.body(), inputs.abis, &mut bytes);
        Self::from_body_digest(inputs, Digest::of(&bytes))
    }

    /// Builds the key and its verified record in one serialization pass.
    /// The pin is a separate key field. Only the body and ABI bytes enter
    /// the body digest.
    ///
    /// # Errors
    ///
    /// The canonical JSON writer of `receipt` rejects the key object.
    pub fn with_record(inputs: &KeyInputs<'_>) -> Result<(InstanceKey, Vec<u8>), CanonicalError> {
        let (bytes, start) = encode_parts(inputs.body.body(), inputs.abis, inputs.pin);
        let key = Self::from_body_digest(inputs, Digest::of(&bytes[start..]))?;
        Ok((key, bytes))
    }

    fn from_body_digest(inputs: &KeyInputs<'_>, body: Digest) -> Result<Self, CanonicalError> {
        let generator = canonical::to_vec(&inputs.generator)?;
        let options = inputs.options;
        let object = format!(
            r#"{{"body":"{}","generator":{},"options":{{"debug_lines":{},"enable_verifier":{},"opt_level":"{}","regalloc_checker":{}}},"pin":"{}"}}"#,
            body.to_hex(),
            String::from_utf8_lossy(&generator),
            options.debug_lines,
            options.enable_verifier,
            options.opt_level.name(),
            options.regalloc_checker,
            inputs.pin.digest().to_hex(),
        );
        canonical::digest_json(object.as_bytes()).map(InstanceKey)
    }

    /// The key digest.
    #[must_use]
    pub fn digest(self) -> Digest {
        self.0
    }
}

/// Everything that decides one code record.
#[derive(Clone, Copy, Debug)]
pub struct KeyInputs<'a> {
    /// The verified body.
    pub body: &'a InstanceBody,
    /// Its ABI records.
    pub abis: &'a AbiRecords,
    /// The stage version of owner `generate` (D38, D51).
    pub generator: &'a str,
    /// The generation options.
    pub options: Options,
    /// The pin.
    pub pin: Pin,
}
