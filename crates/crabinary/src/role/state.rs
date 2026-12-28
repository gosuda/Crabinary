//! Per-attempt compiler role state and safe [`RoleCallbacks`] handlers (D24, D51).

use std::path::{Path, PathBuf};

use instance::callback::{
    GenerateRequest, PublishInstanceRequest, ReadInstanceRequest, ReportMissRequest, SourceDigest,
    VerifyReply, VerifyRequest,
};
use receipt::candidate::CandidateView;
use receipt::capability::{Capability, Uses, generate_named_capability};
use receipt::digest::Digest;
use receipt::grant::{Binding, Grant};
use receipt::keys::{Pin, UnitKey};
use store::{CapabilityMiss, PathCodec};

use super::abi::{CallbackOutcome, RoleCallbacks};
use crate::receipt_auth::PrivateInstanceCache;

mod lowering;
#[cfg(test)]
mod tests;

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
    /// Projection refused an operation that the active authority permits.
    Refused(Capability),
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
    instance_cache: Option<PrivateInstanceCache>,
    used_grants: Vec<(Capability, Binding)>,
    store_hits: Vec<Digest>,
    pub(super) expected_outputs: Vec<PathBuf>,
    aborted_outputs: Vec<PathBuf>,
    standard_library: Option<Vec<String>>,
    observed_sources: Vec<(PathBuf, Digest)>,
    effective_lane: Option<u8>,
    active_capability: Option<Capability>,
    failure: Option<FailureKind>,
    reply_buf: Vec<u8>,
    generator: generate::Generator,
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
            instance_cache: None,
            used_grants: Vec::new(),
            store_hits: Vec::new(),
            expected_outputs: Vec::new(),
            aborted_outputs: Vec::new(),
            standard_library: None,
            observed_sources: Vec::new(),
            effective_lane: None,
            active_capability: None,
            failure: None,
            reply_buf: Vec::new(),
            generator: generate::Generator::default(),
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

    /// Attempt-owned output paths written before codegen that must be cleaned up on abort.
    #[must_use]
    pub fn aborted_outputs(&self) -> &[PathBuf] {
        &self.aborted_outputs
    }

    /// Linked prebuilt standard-library archive names reported by the adapter.
    #[must_use]
    pub fn standard_library(&self) -> Option<&[String]> {
        self.standard_library.as_deref()
    }

    /// Non-secret source files and SHA-256 digests actually consumed by the compiler session.
    #[must_use]
    pub fn observed_sources(&self) -> &[(PathBuf, Digest)] {
        &self.observed_sources
    }

    /// Instance record digests hit in the store during this attempt.
    #[must_use]
    pub fn store_hits(&self) -> &[Digest] {
        &self.store_hits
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
            } => lowering::handle_verify_instance(self, *body, abis, options),
            VerifyRequest::UnitCapabilities {
                capabilities,
                outputs,
                created_outputs,
                standard_library,
                sources,
            } => check_caps(
                self,
                &capabilities,
                (&outputs, &created_outputs),
                standard_library,
                &sources,
            ),
            VerifyRequest::PreclassifyUnwind => handle_preclassify_unwind(self),
        }
    }

    fn on_generate(&mut self, request: &[u8]) -> CallbackOutcome {
        let Ok(packet) = GenerateRequest::decode_bytes(request) else {
            self.generator = generate::Generator::default();
            self.failure = Some(FailureKind::VerifyFailed);
            return CallbackOutcome::Error;
        };
        lowering::handle_generate(self, packet)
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
        if self.instance_cache.is_none() {
            self.instance_cache = PrivateInstanceCache::open_existing_for_read(root);
        }
        let Some(bytes) = self
            .instance_cache
            .as_ref()
            .and_then(|cache| cache.read_instance(digest))
        else {
            return CallbackOutcome::Refuse(Vec::new());
        };
        self.store_hits.push(digest);
        CallbackOutcome::Ok(bytes)
    }

    fn on_publish_instance(&mut self, request: &[u8]) -> CallbackOutcome {
        let Some(root) = self.store_root.as_deref() else {
            return CallbackOutcome::Ok(Vec::new());
        };
        let Some((digest, bytes)) = PublishInstanceRequest::decode_bytes(request)
            .ok()
            .and_then(|pkt| Some((Digest::from_hex(&pkt.instance_key).ok()?, pkt.object_bytes)))
        else {
            self.failure = Some(FailureKind::VerifyFailed);
            return CallbackOutcome::Error;
        };
        let cache = match &mut self.instance_cache {
            Some(cache) => Ok(cache),
            slot @ None => {
                PrivateInstanceCache::open_for_publish(root).map(|cache| slot.insert(cache))
            }
        };
        match cache.and_then(|cache| cache.publish_instance(digest, &bytes)) {
            Ok(()) => CallbackOutcome::Ok(Vec::new()),
            Err(path) => {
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
        if self.failure.is_some() {
            return CallbackOutcome::Refuse(Vec::new());
        }
        let capability = parse_capability_or_unknown(&packet.capability);
        if authority_has_grant(&self.authority, &capability) {
            self.failure = Some(FailureKind::Refused(capability));
            return CallbackOutcome::Refuse(Vec::new());
        }
        let sources = decode_source_digests(&packet.sources);
        self.failure = Some(FailureKind::Miss(CapabilityMiss::new(
            self.unit_key,
            capability,
            sources,
        )));
        CallbackOutcome::Ok(Vec::new())
    }

    fn on_generate_panic(&mut self) {
        self.generator = generate::Generator::default();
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

fn decode_source_digests(entries: &[SourceDigest]) -> Vec<(PathBuf, Digest)> {
    entries
        .iter()
        .filter_map(|entry| {
            Some((
                HOST_PATH_CODEC.decode_path(&entry.path)?,
                Digest::from_hex(&entry.digest).ok()?,
            ))
        })
        .filter(|(path, _)| !crate::compiler_1_101::is_secret_path(path))
        .collect()
}

fn grant_order(capabilities: &[String]) -> impl Iterator<Item = &String> {
    let split = capabilities
        .iter()
        .position(|name| name == "generate.core")
        .unwrap_or(capabilities.len());
    let (before, rest) = capabilities.split_at(split);
    let session = |name: &str| matches!(name, "generate.coverage" | "generate.lto");
    before
        .iter()
        .chain(rest.iter().filter(move |name| session(name)))
        .chain(rest.iter().filter(move |name| !session(name)))
}

fn check_caps(
    state: &mut RoleState,
    capabilities: &[String],
    output_sets: (&[Vec<u8>], &[Vec<u8>]),
    standard_library: Option<Vec<String>>,
    sources: &[SourceDigest],
) -> CallbackOutcome {
    state.expected_outputs = decode_paths(output_sets.0);
    state.aborted_outputs = decode_paths(output_sets.1);
    state.standard_library = standard_library;
    state.observed_sources = decode_source_digests(sources);
    for text in grant_order(capabilities) {
        let cap = parse_capability_or_unknown(text);
        if let Err(missed) = state.check_grant(&cap) {
            return CallbackOutcome::Refuse(String::from(missed).into_bytes());
        }
    }
    CallbackOutcome::Ok(VerifyReply::CapabilitiesAccepted.encode_bytes())
}

fn parse_capability_or_unknown(text: &str) -> Capability {
    text.parse()
        .unwrap_or_else(|_| generate_named_capability("unknown"))
}
