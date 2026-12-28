//! B5 projection and whole-unit grant checks before any cache read or generation.

use std::collections::BTreeSet;

use instance::callback::{
    GenerateRequest, PacketBuffer, PublishInstanceRequest, ReadInstanceRequest, ReportMissRequest,
    VerifyReply, VerifyRequest,
};
use instance::key::{OptLevel as KeyOptLevel, Options as GenOptions};
use instance::record::{RawInstance, decode as decode_verified};
use receipt::capability::{Capability, generate_named_capability};
use receipt::digest::Digest;
use receipt::keys::Pin;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{DebugInfo, OptLevel};
use rustc_target::spec::PanicStrategy;

use super::PreparedUnit;
use super::io::{
    encoded_created_output_paths, encoded_output_paths, linked_standard_library_rlibs,
};
use super::sources::{SharedObservedSources, collect_observed_sources};
use crate::backend::BackendKind;
use crate::detect::{SessionOptions, instance_capabilities, session_capabilities};
use crate::entry::{CallbackReply, HostCallbacks};
use crate::project::{
    ProjectedUnit, project_unit_for_detection, synthesize_allocator_shims, synthesize_entry_shim,
    target_descriptor,
};

/// The adapter has reported a miss or a callback failed.
#[derive(Clone, Copy, Debug)]
pub struct ProductAbort;

struct VerifiedItem {
    instance_key: String,
    verified_bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(crate) struct UnitSession<'a, 'tcx> {
    pub(crate) tcx: TyCtxt<'tcx>,
    pub(crate) host: HostCallbacks,
    pub(crate) observed: &'a SharedObservedSources,
    pub(crate) forced: bool,
}

/// Reference replay checks even the requirements of items that failed projection.
/// Only the product lane lowers objects, and only after every item passed.
pub(crate) fn prepare_unit(
    session: UnitSession<'_, '_>,
    kind: BackendKind,
    args: Vec<String>,
) -> Result<Option<PreparedUnit>, ProductAbort> {
    let tcx = session.tcx;
    let version = include_bytes!(concat!(env!("OUT_DIR"), "/rustc-vV"));
    let pin = Pin::new(Digest::of(version));
    let mut unit = project_unit_for_detection(tcx, &pin);
    let allocator = add_shims(tcx, &pin, &mut unit);
    let options = gen_options(session);
    let session_options = SessionOptions {
        args,
        needs_codegen: true,
        panic_unwind: tcx.sess.panic_strategy() == PanicStrategy::Unwind,
        debug_vars: false,
    };
    let mut required = unit.required;
    session_capabilities(&session_options, &mut required);
    let lower = kind == BackendKind::Product && unit.refusal.is_none();
    let mut buffer = PacketBuffer::default();
    let mut verify = |items: Vec<RawInstance>| {
        let mut verified = Vec::with_capacity(if lower { items.len() } else { 0 });
        for raw in items {
            let item =
                verify_one_item(session.host, raw, options, &mut required, &mut buffer)?;
            verified.extend(lower.then_some(item));
        }
        Ok::<_, ProductAbort>(verified)
    };
    let regular_items = verify(unit.instances)?;
    let alloc_items = verify(allocator)?;
    let primary = check_unit_grants(session, required)?;
    if kind == BackendKind::Reference {
        return Ok(None);
    }
    if let Some(refusal) = unit.refusal {
        send_miss(session, refusal.capability());
        return Err(ProductAbort);
    }
    let regular_objects =
        generate_regular_objects(session, regular_items, options, &primary, &mut buffer)?;
    let allocator_object =
        generate_allocator_object(session, alloc_items, options, &primary, &mut buffer)?;
    Ok(Some(PreparedUnit {
        regular_objects,
        allocator_object,
    }))
}

fn add_shims(tcx: TyCtxt<'_>, pin: &Pin, unit: &mut ProjectedUnit) -> Vec<RawInstance> {
    if let Some(refusal) = &unit.refusal {
        unit.required.insert(refusal.capability().clone());
    }
    match synthesize_entry_shim(tcx, pin) {
        Ok(Some(entry)) => unit.instances.push(entry),
        Ok(None) => {}
        Err(error) => {
            unit.required.insert(error.capability().clone());
            unit.refusal.get_or_insert(error);
        }
    }
    match synthesize_allocator_shims(tcx, pin) {
        Ok(allocator) => allocator,
        Err(error) => {
            unit.required.insert(error.capability().clone());
            unit.refusal.get_or_insert(error);
            Vec::new()
        }
    }
}

fn verify_one_item(
    host: HostCallbacks,
    raw: RawInstance,
    options: GenOptions,
    required: &mut BTreeSet<Capability>,
    buffer: &mut PacketBuffer,
) -> Result<VerifiedItem, ProductAbort> {
    let req = VerifyRequest::Instance {
        body: Box::new(raw.body),
        abis: raw.abis,
        options,
    };
    let CallbackReply::Ok(bytes) = req.with_bytes(buffer, |bytes| host.verify(bytes)) else {
        return Err(ProductAbort);
    };
    let Ok(VerifyReply::Verified {
        pin_hex,
        instance_key,
        verified_bytes,
    }) = VerifyReply::decode_bytes(&bytes)
    else {
        return Err(ProductAbort);
    };
    if Digest::from_hex(&pin_hex).ok() != Some(raw.pin.digest()) {
        return Err(ProductAbort);
    }
    let (body, records) = decode_verified(&verified_bytes, &raw.pin).map_err(|_| ProductAbort)?;
    instance_capabilities(body.body(), &records, required);
    Ok(VerifiedItem {
        instance_key,
        verified_bytes,
    })
}

fn check_unit_grants(
    session: UnitSession<'_, '_>,
    mut required: BTreeSet<Capability>,
) -> Result<String, ProductAbort> {
    let tcx = session.tcx;
    if required.is_empty() {
        required.insert(generate_named_capability("core"));
    }
    let req = VerifyRequest::UnitCapabilities {
        capabilities: required.iter().cloned().map(String::from).collect(),
        outputs: encoded_output_paths(tcx),
        created_outputs: encoded_created_output_paths(tcx),
        standard_library: linked_standard_library_rlibs(tcx),
        sources: collect_observed_sources(tcx.sess, session.observed),
    };
    match session.host.verify(&req.encode_bytes()) {
        CallbackReply::Ok(_) => required
            .into_iter()
            .next()
            .map(String::from)
            .ok_or(ProductAbort),
        CallbackReply::Refuse(missed) => {
            report_refused_capability(session, &missed);
            Err(ProductAbort)
        }
        CallbackReply::Error => Err(ProductAbort),
    }
}

fn generate_regular_objects(
    session: UnitSession<'_, '_>,
    items: Vec<VerifiedItem>,
    options: GenOptions,
    capability: &str,
    buffer: &mut PacketBuffer,
) -> Result<Vec<Vec<u8>>, ProductAbort> {
    if items.is_empty() {
        let triple = target_descriptor(session.tcx.sess).triple;
        let req = GenerateRequest::Empty {
            triple,
            capability: capability.to_owned(),
        };
        return run_generate(session, &req, buffer).map(|bytes| vec![bytes]);
    }
    let mut objects = Vec::with_capacity(items.len());
    for item in items {
        let object = generate_or_read_item(session, item, options, capability, buffer)?;
        objects.push(object);
    }
    Ok(objects)
}

fn generate_or_read_item(
    session: UnitSession<'_, '_>,
    item: VerifiedItem,
    options: GenOptions,
    capability: &str,
    buffer: &mut PacketBuffer,
) -> Result<Vec<u8>, ProductAbort> {
    let read_req = ReadInstanceRequest {
        instance_key: item.instance_key,
    };
    let read = read_req.with_bytes(buffer, |bytes| session.host.read_instance(bytes));
    if let CallbackReply::Ok(cached) = read {
        return Ok(cached);
    }
    let gen_req = GenerateRequest::Single {
        verified_bytes: item.verified_bytes,
        options,
        capability: capability.to_owned(),
    };
    let bytes = run_generate(session, &gen_req, buffer)?;
    publish_cached_object(session.host, read_req.instance_key, bytes, buffer)
}

fn generate_allocator_object(
    session: UnitSession<'_, '_>,
    items: Vec<VerifiedItem>,
    options: GenOptions,
    capability: &str,
    buffer: &mut PacketBuffer,
) -> Result<Option<Vec<u8>>, ProductAbort> {
    if items.is_empty() {
        return Ok(None);
    }
    let read_req = ReadInstanceRequest {
        instance_key: allocator_group_key(&items),
    };
    let read = read_req.with_bytes(buffer, |bytes| session.host.read_instance(bytes));
    if let CallbackReply::Ok(cached) = read {
        return Ok(Some(cached));
    }
    let gen_req = GenerateRequest::Merged {
        items: items.into_iter().map(|item| item.verified_bytes).collect(),
        options,
        capability: capability.to_owned(),
    };
    let bytes = run_generate(session, &gen_req, buffer)?;
    publish_cached_object(session.host, read_req.instance_key, bytes, buffer).map(Some)
}

fn allocator_group_key(items: &[VerifiedItem]) -> String {
    let mut combined = String::from("allocator-v1");
    for item in items {
        combined.push(':');
        combined.push_str(&item.instance_key);
    }
    Digest::of(combined.as_bytes()).to_hex()
}

fn publish_cached_object(
    host: HostCallbacks,
    instance_key: String,
    object_bytes: Vec<u8>,
    buffer: &mut PacketBuffer,
) -> Result<Vec<u8>, ProductAbort> {
    let pub_req = PublishInstanceRequest {
        instance_key,
        object_bytes,
    };
    match pub_req.with_bytes(buffer, |bytes| host.publish_instance(bytes)) {
        CallbackReply::Error => Err(ProductAbort),
        CallbackReply::Ok(_) | CallbackReply::Refuse(_) => Ok(pub_req.object_bytes),
    }
}

fn run_generate(
    session: UnitSession<'_, '_>,
    req: &GenerateRequest,
    buffer: &mut PacketBuffer,
) -> Result<Vec<u8>, ProductAbort> {
    match req.with_bytes(buffer, |bytes| session.host.generate(bytes)) {
        CallbackReply::Ok(bytes) => Ok(bytes),
        CallbackReply::Refuse(missed) => {
            report_refused_capability(session, &missed);
            Err(ProductAbort)
        }
        CallbackReply::Error => Err(ProductAbort),
    }
}

fn report_refused_capability(session: UnitSession<'_, '_>, missed_bytes: &[u8]) {
    let cap = std::str::from_utf8(missed_bytes)
        .ok()
        .and_then(|name| name.parse::<Capability>().ok())
        .unwrap_or_else(|| generate_named_capability("unknown"));
    send_miss(session, &cap);
}

fn send_miss(session: UnitSession<'_, '_>, capability: &Capability) {
    let req = ReportMissRequest {
        capability: String::from(capability.clone()),
        sources: collect_observed_sources(session.tcx.sess, session.observed),
        created_outputs: encoded_created_output_paths(session.tcx),
    };
    let _ = session.host.report_miss(&req.encode_bytes());
}

fn gen_options(session: UnitSession<'_, '_>) -> GenOptions {
    let sess = session.tcx.sess;
    let debug_lines = sess.opts.debuginfo != DebugInfo::None;
    let opt_level = match sess.opts.optimize {
        OptLevel::No => KeyOptLevel::None,
        _ => KeyOptLevel::Speed,
    };
    let verify = session.forced || sess.verify_llvm_ir();
    GenOptions {
        debug_lines,
        enable_verifier: verify,
        opt_level,
        regalloc_checker: verify,
    }
}
