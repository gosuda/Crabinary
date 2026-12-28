//! Binary callback request and reply records shared by the role and adapter (D24, D51).

use crate::abi::AbiRecords;
use crate::body::Body;
use crate::key::{OptLevel, Options};
use crate::record::DecodeError;
use crate::wire::{Reader, Wire, wire_enum, wire_struct};

/// One source file path and its SHA-256 hex digest observed by the compiler session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDigest {
    /// Lossless host-encoded source path bytes.
    pub path: Vec<u8>,
    /// Lowercase 64-character hexadecimal SHA-256 digest.
    pub digest: String,
}

/// Request payload of the `verify` callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyRequest {
    /// Verify one projected `(body, abis)` pair and compute its [`InstanceKey`](crate::key::InstanceKey).
    Instance {
        /// Unverified B5 body.
        body: Box<Body>,
        /// Call ABI table referenced by `body`.
        abis: AbiRecords,
        /// Generation options that participate in the instance key.
        options: Options,
    },
    /// Check the sorted required capabilities of the unit and register its output paths and observed sources.
    UnitCapabilities {
        /// Required capability strings (`<owner>.<name>`).
        capabilities: Vec<String>,
        /// Expected final unit output file paths in host-encoded bytes.
        outputs: Vec<Vec<u8>>,
        /// Attempt-owned output paths already written before codegen in host-encoded bytes.
        created_outputs: Vec<Vec<u8>>,
        /// Linked prebuilt standard-library `.rlib` file names when the invocation links, in sorted order.
        standard_library: Option<Vec<String>>,
        /// Non-secret source files and digests actually consumed by the compiler session.
        sources: Vec<SourceDigest>,
    },
    /// Query whether `generate.unwind` is live before analysis for unforced lane selection (rule 5).
    PreclassifyUnwind,
}

/// Reply payload of the `verify` callback on status `0`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyReply {
    /// Verification succeeded under `pin_hex`.
    Verified {
        /// Lowercase hexadecimal pin digest of the role.
        pin_hex: String,
        /// Lowercase hexadecimal [`InstanceKey`](crate::key::InstanceKey) digest.
        instance_key: String,
        /// Canonical verified instance bytes (`instance::record::encode`).
        verified_bytes: Vec<u8>,
    },
    /// Every requested unit capability is authorized.
    CapabilitiesAccepted,
}

/// Request payload of the `generate` callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenerateRequest {
    /// Lower one verified instance to relocatable object file bytes.
    Single {
        /// Verified canonical instance bytes from [`VerifyReply::Verified`].
        verified_bytes: Vec<u8>,
        /// Generation options.
        options: Options,
        /// Primary capability charged to this generation call.
        capability: String,
    },
    /// Lower and merge a group of verified shim instances into one relocatable object file.
    Merged {
        /// Verified canonical instance byte blobs.
        items: Vec<Vec<u8>>,
        /// Generation options.
        options: Options,
        /// Primary capability charged to this generation call.
        capability: String,
    },
    /// Emit an empty relocatable object file for `triple` when a unit has zero monomorphic items.
    Empty {
        /// Target triple string.
        triple: String,
        /// Primary capability charged to this generation call.
        capability: String,
    },
}

/// Request payload of the `read_instance` callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadInstanceRequest {
    /// Lowercase hexadecimal [`InstanceKey`](crate::key::InstanceKey) digest.
    pub instance_key: String,
}

/// Request payload of the `publish_instance` callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishInstanceRequest {
    /// Lowercase hexadecimal [`InstanceKey`](crate::key::InstanceKey) digest.
    pub instance_key: String,
    /// Relocatable object file bytes produced by `generate`.
    pub object_bytes: Vec<u8>,
}

/// Request payload of the `report_miss` callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportMissRequest {
    /// Missed capability string (`<owner>.<name>`).
    pub capability: String,
    /// Non-secret source files read by the compiler session.
    pub sources: Vec<SourceDigest>,
    /// Attempt-owned output paths already written before codegen in host-encoded bytes.
    pub created_outputs: Vec<Vec<u8>>,
}

impl Wire for OptLevel {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            OptLevel::None => out.push(0),
            OptLevel::Speed => out.push(1),
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.byte()? {
            0 => Ok(OptLevel::None),
            1 => Ok(OptLevel::Speed),
            _ => Err(DecodeError::Tag),
        }
    }
}

wire_struct!(Options {
    debug_lines,
    enable_verifier,
    opt_level,
    regalloc_checker,
});

wire_struct!(SourceDigest { path, digest });
wire_struct!(ReadInstanceRequest { instance_key });
wire_struct!(PublishInstanceRequest {
    instance_key,
    object_bytes,
});
wire_struct!(ReportMissRequest {
    capability,
    sources,
    created_outputs,
});

wire_enum!(VerifyRequest {
    0 => Instance { body, abis, options },
    1 => UnitCapabilities { capabilities, outputs, created_outputs, standard_library, sources },
    2 => PreclassifyUnwind,
});

wire_enum!(VerifyReply {
    0 => Verified { pin_hex, instance_key, verified_bytes },
    1 => CapabilitiesAccepted,
});

wire_enum!(GenerateRequest {
    0 => Single { verified_bytes, options, capability },
    1 => Merged { items, options, capability },
    2 => Empty { triple, capability },
});

const MAX_PACKET_CAPACITY: usize = 64 * 1024;

/// One serial callback stream retains at most 64 KiB between calls.
/// The callback may borrow the encoded bytes only until it returns.
#[derive(Default)]
pub struct PacketBuffer(Vec<u8>);

/// Encodes a callback wire message into canonical bytes.
macro_rules! impl_packet {
    ($($ty:ty),+ $(,)?) => {$(
        impl $ty {
            /// Serializes `self` into wire bytes.
            #[must_use]
            pub fn encode_bytes(&self) -> Vec<u8> {
                let mut out = Vec::new();
                Wire::encode(self, &mut out);
                out
            }

            /// Calls `send` with the canonical encoding and recycles small allocations.
            pub fn with_bytes<T>(
                &self,
                buffer: &mut PacketBuffer,
                send: impl FnOnce(&[u8]) -> T,
            ) -> T {
                let mut out = std::mem::take(&mut buffer.0);
                Wire::encode(self, &mut out);
                let reply = send(&out);
                if out.capacity() <= MAX_PACKET_CAPACITY {
                    out.clear();
                    buffer.0 = out;
                }
                reply
            }

            /// Deserializes `Self` from complete wire bytes.
            ///
            /// # Errors
            ///
            /// Returns [`DecodeError`] when `bytes` is malformed or has trailing bytes.
            pub fn decode_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
                let mut reader = Reader::new(bytes);
                let value = Wire::decode(&mut reader)?;
                reader.finish()?;
                Ok(value)
            }
        }
    )+};
}

impl_packet!(
    SourceDigest,
    VerifyRequest,
    VerifyReply,
    GenerateRequest,
    ReadInstanceRequest,
    PublishInstanceRequest,
    ReportMissRequest,
);

#[cfg(test)]
mod tests {
    use super::{
        GenerateRequest, MAX_PACKET_CAPACITY, PacketBuffer, PublishInstanceRequest,
        ReadInstanceRequest, ReportMissRequest, SourceDigest, VerifyReply, VerifyRequest,
    };
    use crate::key::{OptLevel, Options};

    fn check_callback_packets_round_trip() {
        let opts = Options {
            debug_lines: false,
            enable_verifier: true,
            opt_level: OptLevel::Speed,
            regalloc_checker: false,
        };
        let unit_req = VerifyRequest::UnitCapabilities {
            capabilities: vec!["generate.core".to_owned()],
            outputs: vec![b"out/lib.rlib".to_vec()],
            created_outputs: vec![b"out/lib.d".to_vec()],
            standard_library: Some(vec!["libstd-aa.rlib".to_owned()]),
            sources: vec![SourceDigest {
                path: b"/tmp/src/lib.rs".to_vec(),
                digest: "ff".repeat(32),
            }],
        };
        assert_eq!(
            VerifyRequest::decode_bytes(&unit_req.encode_bytes()),
            Ok(unit_req)
        );
        assert_eq!(
            VerifyRequest::decode_bytes(&VerifyRequest::PreclassifyUnwind.encode_bytes()),
            Ok(VerifyRequest::PreclassifyUnwind)
        );
        let reply = VerifyReply::Verified {
            pin_hex: "aa".repeat(32),
            instance_key: "bb".repeat(32),
            verified_bytes: vec![1, 2, 3],
        };
        assert_eq!(VerifyReply::decode_bytes(&reply.encode_bytes()), Ok(reply));
        let gen_req = GenerateRequest::Single {
            verified_bytes: vec![4, 5],
            options: opts,
            capability: "generate.core".to_owned(),
        };
        assert_eq!(
            GenerateRequest::decode_bytes(&gen_req.encode_bytes()),
            Ok(gen_req)
        );
        let read_req = ReadInstanceRequest {
            instance_key: "cc".repeat(32),
        };
        assert_eq!(
            ReadInstanceRequest::decode_bytes(&read_req.encode_bytes()),
            Ok(read_req)
        );
        let pub_req = PublishInstanceRequest {
            instance_key: "dd".repeat(32),
            object_bytes: vec![9, 8, 7],
        };
        assert_eq!(
            PublishInstanceRequest::decode_bytes(&pub_req.encode_bytes()),
            Ok(pub_req)
        );
        let miss_req = ReportMissRequest {
            capability: "generate.unwind".to_owned(),
            sources: vec![SourceDigest {
                path: b"/tmp/src.rs".to_vec(),
                digest: "ee".repeat(32),
            }],
            created_outputs: vec![b"/tmp/lib.d".to_vec()],
        };
        assert_eq!(
            ReportMissRequest::decode_bytes(&miss_req.encode_bytes()),
            Ok(miss_req)
        );
    }

    fn check_reused_packet_bytes() {
        let mut buffer = PacketBuffer::default();
        let request = GenerateRequest::Empty {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            capability: "generate.core".to_owned(),
        };
        let expected = request.encode_bytes();
        let stored = request.with_bytes(&mut buffer, |bytes| {
            assert_eq!(bytes, expected);
            bytes.as_ptr()
        });
        assert_eq!(buffer.0, [] as [u8; 0]);
        assert_eq!(buffer.0.as_ptr(), stored);
        let probe = VerifyRequest::PreclassifyUnwind;
        probe.with_bytes(&mut buffer, |bytes| {
            assert_eq!(bytes, &[2]);
            assert_eq!(bytes.as_ptr(), stored);
        });
    }

    #[test]
    fn callbacks_share_capacity_without_a_stale_suffix() {
        check_reused_packet_bytes();
    }

    fn check_large_packet() {
        let mut buffer = PacketBuffer::default();
        let large = PublishInstanceRequest {
            instance_key: "ab".repeat(32),
            object_bytes: vec![7; MAX_PACKET_CAPACITY + 1],
        };
        assert_eq!(
            large.with_bytes(&mut buffer, PublishInstanceRequest::decode_bytes),
            Ok(large)
        );
        assert_eq!(buffer.0.capacity(), 0);
        let next = ReadInstanceRequest {
            instance_key: "cd".repeat(32),
        };
        assert_eq!(
            next.with_bytes(&mut buffer, ReadInstanceRequest::decode_bytes),
            Ok(next)
        );
        assert!(buffer.0.capacity() > 0);
    }

    #[test]
    fn oversized_packets_are_sent_and_then_released() {
        check_large_packet();
    }

    #[test]
    fn an_unwinding_callback_discards_its_workspace() {
        check_unwinding_callback();
    }

    fn check_unwinding_callback() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let mut buffer = PacketBuffer::default();
        let request = VerifyRequest::PreclassifyUnwind;
        request.with_bytes(&mut buffer, |_| ());
        assert!(buffer.0.capacity() > 0);
        let result = catch_unwind(AssertUnwindSafe(|| {
            request.with_bytes(&mut buffer, |_| std::panic::resume_unwind(Box::new(())));
        }));
        assert!(result.is_err());
        assert_eq!(buffer.0.capacity(), 0);
        request.with_bytes(&mut buffer, |bytes| assert_eq!(bytes, &[2]));
    }

    #[test]
    fn callback_packets_round_trip() {
        check_callback_packets_round_trip();
    }
}
