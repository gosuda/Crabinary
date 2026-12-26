//! Per-attempt compiler role state and safe [`RoleCallbacks`] handlers (D24, D51).

use std::path::{Path, PathBuf};

use generate::{CodeRecord, empty_record, generate as lower_instance};
use instance::callback::{
    GenerateRequest, PublishInstanceRequest, ReadInstanceRequest, ReportMissRequest, VerifyReply,
    VerifyRequest,
};
use instance::key::{InstanceKey, KeyInputs, Options as GenOptions};
use instance::record::{RawInstance, decode as decode_verified, encode as encode_verified};
use instance::verify::verify as verify_instance;
use receipt::candidate::CandidateView;
use receipt::capability::{Capability, Uses, generate_named_capability};
use receipt::digest::Digest;
use receipt::grant::{Binding, Grant};
use receipt::keys::{Pin, UnitKey};
use store::{CapabilityMiss, PathCodec, Store};

use super::abi::{CallbackOutcome, RoleCallbacks};

/// Host-local path codec delegating to [`platform::fs`].
#[derive(Debug)]
pub struct HostPathCodec;

/// Shared static [`HostPathCodec`] instance.
pub static HOST_PATH_CODEC: HostPathCodec = HostPathCodec;

impl PathCodec for HostPathCodec {
    fn encode_path(&self, path: &Path) -> Vec<u8> {
        platform::fs::encode_path(path)
    }

    fn decode_path(&self, bytes: &[u8]) -> Option<PathBuf> {
        platform::fs::decode_path(bytes)
    }
}

/// Authority source consulted by the single grant-check entry point (D20, D51).
#[derive(Clone, Debug)]
pub enum AuthorityView {
    /// Forced candidate views decoded from `CRABINARY_CANDIDATE_FD`.
    Candidate(Vec<CandidateView>),
    /// Unrevoked shipped grants for the target triple.
    Grants(Vec<Grant>),
}

/// Terminal failure or miss recorded during an adapter invocation.
#[derive(Clone, Debug)]
pub enum FailureKind {
    /// A required capability had no grant or lowering.
    Miss(CapabilityMiss),
    /// A caught panic inside `generate` (Architecture lane rule 13).
    Crash {
        /// Capability charged to the panicking `generate` call.
        capability: Capability,
        /// Sorted distinct grants used by the unit before the crash.
        grants: Vec<(Capability, Binding)>,
    },
    /// Publishing an instance record to the store failed.
    StoreWriteFailed(PathBuf),
    /// B5 instance verification failed.
    VerifyFailed,
}

/// Mutable state owned by the compiler role across one `crabinary_adapter_v1` invocation.
pub struct RoleState {
    pin: Pin,
    unit_key: UnitKey,
    authority: AuthorityView,
    store_root: Option<PathBuf>,
    used_grants: Vec<(Capability, Binding)>,
    expected_outputs: Vec<PathBuf>,
    aborted_outputs: Vec<PathBuf>,
    effective_lane: Option<u8>,
    active_capability: Option<Capability>,
    failure: Option<FailureKind>,
    reply_buf: Vec<u8>,
}

impl RoleState {
    /// Constructs the role state for one unit invocation.
    #[must_use]
    pub fn new(
        pin: Pin,
        unit_key: UnitKey,
        authority: AuthorityView,
        store_root: Option<PathBuf>,
    ) -> RoleState {
        RoleState {
            pin,
            unit_key,
            authority,
            store_root,
            used_grants: Vec::new(),
            expected_outputs: Vec::new(),
            aborted_outputs: Vec::new(),
            effective_lane: None,
            active_capability: None,
            failure: None,
            reply_buf: Vec::new(),
        }
    }

    /// The launch unit key.
    #[must_use]
    pub fn unit_key(&self) -> UnitKey {
        self.unit_key
    }

    /// Takes the recorded miss or error, if any occurred.
    pub fn take_failure(&mut self) -> Option<FailureKind> {
        self.failure.take()
    }

    /// Expected final output paths reported by the adapter session.
    #[must_use]
    pub fn expected_outputs(&self) -> &[PathBuf] {
        &self.expected_outputs
    }

    /// Attempt-owned output paths written before codegen that must be cleaned up on abort.
    #[must_use]
    pub fn aborted_outputs(&self) -> &[PathBuf] {
        &self.aborted_outputs
    }

    /// Resolved generation lane byte (`0` = `ProductCode`, `1` = `ReferenceCode`).
    #[must_use]
    pub fn effective_lane(&self, default_lane: u8) -> u8 {
        self.effective_lane.unwrap_or(default_lane)
    }

    /// Sorted and deduplicated grants used during this attempt (D51).
    #[must_use]
    pub fn sorted_used_grants(&self) -> Vec<(Capability, Binding)> {
        Vec::from(Uses::new(self.used_grants.clone()))
    }

    /// The single grant-checking entry point required by D51.
    ///
    /// # Errors
    ///
    /// Returns `Err(capability)` when `capability` is absent from the active view.
    pub fn check_grant(&mut self, capability: &Capability) -> Result<(), Capability> {
        match &self.authority {
            AuthorityView::Candidate(views) => views
                .iter()
                .any(|view| view.capability() == capability)
                .then_some(())
                .ok_or_else(|| capability.clone()),
            AuthorityView::Grants(grants) => {
                let grant = grants
                    .iter()
                    .find(|item| item.capability() == capability)
                    .ok_or_else(|| capability.clone())?;
                self.used_grants
                    .push((grant.capability().clone(), grant.binding().clone()));
                Ok(())
            }
        }
    }
}

impl RoleCallbacks for RoleState {
    fn on_verify(&mut self, request: &[u8]) -> CallbackOutcome {
        let Ok(packet) = VerifyRequest::decode_bytes(request) else {
            self.failure = Some(FailureKind::VerifyFailed);
            return CallbackOutcome::Error;
        };
        match packet {
            VerifyRequest::Instance {
                body,
                abis,
                options,
            } => handle_verify_instance(self, *body, abis, options),
            VerifyRequest::UnitCapabilities {
                capabilities,
                outputs,
                created_outputs,
            } => check_caps(self, &capabilities, &outputs, &created_outputs),
            VerifyRequest::PreclassifyUnwind => handle_preclassify_unwind(self),
        }
    }

    fn on_generate(&mut self, request: &[u8]) -> CallbackOutcome {
        let Ok(packet) = GenerateRequest::decode_bytes(request) else {
            self.failure = Some(FailureKind::VerifyFailed);
            return CallbackOutcome::Error;
        };
        handle_generate(self, packet)
    }

    fn on_read_instance(&mut self, request: &[u8]) -> CallbackOutcome {
        let Some(root) = &self.store_root else {
            return CallbackOutcome::Refuse(Vec::new());
        };
        let Some(digest) = ReadInstanceRequest::decode_bytes(request)
            .ok()
            .and_then(|pkt| Digest::from_hex(&pkt.instance_key).ok())
        else {
            return CallbackOutcome::Refuse(Vec::new());
        };
        match Store::new(root.clone(), &HOST_PATH_CODEC).read_instance(digest) {
            Ok(Some(bytes)) => CallbackOutcome::Ok(bytes),
            _ => CallbackOutcome::Refuse(Vec::new()),
        }
    }

    fn on_publish_instance(&mut self, request: &[u8]) -> CallbackOutcome {
        let Some(root) = &self.store_root else {
            return CallbackOutcome::Ok(Vec::new());
        };
        let Some((digest, bytes)) = PublishInstanceRequest::decode_bytes(request)
            .ok()
            .and_then(|pkt| Some((Digest::from_hex(&pkt.instance_key).ok()?, pkt.object_bytes)))
        else {
            self.failure = Some(FailureKind::VerifyFailed);
            return CallbackOutcome::Error;
        };
        match Store::new(root.clone(), &HOST_PATH_CODEC).publish_instance(digest, &bytes) {
            Ok(()) => CallbackOutcome::Ok(Vec::new()),
            Err(err) => {
                let path = err.path().cloned().unwrap_or_else(|| root.clone());
                self.failure = Some(FailureKind::StoreWriteFailed(path));
                CallbackOutcome::Error
            }
        }
    }

    fn on_report_miss(&mut self, request: &[u8]) -> CallbackOutcome {
        let Ok(packet) = ReportMissRequest::decode_bytes(request) else {
            return CallbackOutcome::Error;
        };
        self.aborted_outputs = decode_paths(&packet.created_outputs);
        let capability = parse_capability_or_unknown(&packet.capability);
        let sources = packet
            .sources
            .iter()
            .filter_map(|entry| {
                Some((
                    HOST_PATH_CODEC.decode_path(&entry.path)?,
                    Digest::from_hex(&entry.digest).ok()?,
                ))
            })
            .collect();
        self.failure = Some(FailureKind::Miss(CapabilityMiss::new(
            self.unit_key,
            capability,
            sources,
        )));
        CallbackOutcome::Ok(Vec::new())
    }

    fn on_generate_panic(&mut self) {
        let capability = self
            .active_capability
            .take()
            .unwrap_or_else(|| generate_named_capability("unknown"));
        self.failure = Some(FailureKind::Crash {
            capability,
            grants: self.sorted_used_grants(),
        });
    }

    fn set_reply(&mut self, bytes: Vec<u8>) -> (*const u8, usize) {
        self.reply_buf = bytes;
        let len = self.reply_buf.len();
        let ptr = if len == 0 {
            std::ptr::null()
        } else {
            self.reply_buf.as_ptr()
        };
        (ptr, len)
    }
}

fn authority_has_grant(authority: &AuthorityView, capability: &Capability) -> bool {
    match authority {
        AuthorityView::Candidate(views) => views.iter().any(|view| view.capability() == capability),
        AuthorityView::Grants(grants) => grants.iter().any(|item| item.capability() == capability),
    }
}

fn handle_preclassify_unwind(state: &mut RoleState) -> CallbackOutcome {
    if authority_has_grant(&state.authority, &generate_named_capability("unwind")) {
        return CallbackOutcome::Ok(VerifyReply::CapabilitiesAccepted.encode_bytes());
    }
    state.effective_lane = Some(1);
    CallbackOutcome::Refuse(Vec::new())
}

fn decode_paths(encoded: &[Vec<u8>]) -> Vec<PathBuf> {
    encoded
        .iter()
        .filter_map(|raw| HOST_PATH_CODEC.decode_path(raw))
        .collect()
}

fn handle_verify_instance(
    state: &mut RoleState,
    body: instance::body::Body,
    abis: instance::abi::AbiRecords,
    options: GenOptions,
) -> CallbackOutcome {
    let raw = RawInstance {
        pin: state.pin,
        body,
        abis,
    };
    let Ok((verified_body, verified_abis)) = verify_instance(raw, &state.pin) else {
        state.failure = Some(FailureKind::VerifyFailed);
        return CallbackOutcome::Error;
    };
    let Ok(key) = InstanceKey::new(&KeyInputs {
        body: &verified_body,
        abis: &verified_abis,
        generator: crate::GENERATOR_VERSION,
        options,
        pin: state.pin,
    }) else {
        state.failure = Some(FailureKind::VerifyFailed);
        return CallbackOutcome::Error;
    };
    let reply = VerifyReply::Verified {
        pin_hex: state.pin.digest().to_hex(),
        instance_key: key.digest().to_hex(),
        verified_bytes: encode_verified(&verified_body, &verified_abis, state.pin),
    };
    CallbackOutcome::Ok(reply.encode_bytes())
}

fn check_caps(
    state: &mut RoleState,
    capabilities: &[String],
    outputs: &[Vec<u8>],
    created_outputs: &[Vec<u8>],
) -> CallbackOutcome {
    state.expected_outputs = decode_paths(outputs);
    state.aborted_outputs = decode_paths(created_outputs);
    for text in capabilities {
        let cap = parse_capability_or_unknown(text);
        if let Err(missed) = state.check_grant(&cap) {
            return CallbackOutcome::Refuse(String::from(missed).into_bytes());
        }
    }
    CallbackOutcome::Ok(VerifyReply::CapabilitiesAccepted.encode_bytes())
}

fn handle_generate(state: &mut RoleState, packet: GenerateRequest) -> CallbackOutcome {
    let (GenerateRequest::Single { capability, .. }
    | GenerateRequest::Merged { capability, .. }
    | GenerateRequest::Empty { capability, .. }) = &packet;
    let cap = parse_capability_or_unknown(capability);
    if let Err(missed) = state.check_grant(&cap) {
        return CallbackOutcome::Refuse(String::from(missed).into_bytes());
    }
    state.active_capability = Some(cap);
    let result = lower_packet(state.pin, packet);
    state.active_capability = None;
    match result {
        Ok(Ok(bytes)) => CallbackOutcome::Ok(bytes),
        Ok(Err(missed)) => CallbackOutcome::Refuse(String::from(missed).into_bytes()),
        Err(()) => {
            state.failure = Some(FailureKind::VerifyFailed);
            CallbackOutcome::Error
        }
    }
}

fn lower_packet(pin: Pin, packet: GenerateRequest) -> Result<Result<Vec<u8>, Capability>, ()> {
    match packet {
        GenerateRequest::Single {
            verified_bytes,
            options,
            ..
        } => {
            let (body, abis) = decode_verified(&verified_bytes, &pin).map_err(|_| ())?;
            Ok(lower_instance(body, abis, options).and_then(|rec| emit_record(&rec)))
        }
        GenerateRequest::Merged { items, options, .. } => lower_merged(pin, &items, options),
        GenerateRequest::Empty { triple, .. } => {
            Ok(empty_record(&triple).and_then(|rec| emit_record(&rec)))
        }
    }
}

fn lower_merged(
    pin: Pin,
    items: &[Vec<u8>],
    options: GenOptions,
) -> Result<Result<Vec<u8>, Capability>, ()> {
    let mut records = Vec::with_capacity(items.len());
    for verified_bytes in items {
        let (body, abis) = decode_verified(verified_bytes, &pin).map_err(|_| ())?;
        match lower_instance(body, abis, options) {
            Ok(record) => records.push(record),
            Err(missed) => return Ok(Err(missed)),
        }
    }
    let Some(merged) = CodeRecord::merge(&records) else {
        return Ok(Err(generate_named_capability("unknown")));
    };
    Ok(emit_record(&merged))
}

fn emit_record(record: &CodeRecord) -> Result<Vec<u8>, Capability> {
    record
        .emit()
        .map_err(|_| generate_named_capability("unknown"))
}

fn parse_capability_or_unknown(text: &str) -> Capability {
    text.parse()
        .unwrap_or_else(|_| generate_named_capability("unknown"))
}
