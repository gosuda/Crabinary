//! B5 unit projection, callback verification, capability checking and object generation.

use instance::abi::AbiRecords;
use instance::callback::{
    GenerateRequest, PublishInstanceRequest, ReadInstanceRequest, ReportMissRequest, VerifyReply,
    VerifyRequest,
};
use instance::key::{OptLevel as KeyOptLevel, Options as GenOptions};
use instance::record::{InstanceBody, RawInstance, decode as decode_verified};
use receipt::capability::{Capability, Owner, generate_named_capability};
use receipt::digest::Digest;
use receipt::keys::Pin;
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_session::config::{DebugInfo, OptLevel};
use rustc_target::spec::PanicStrategy;

use super::PreparedUnit;
use super::io::{
    encoded_created_output_paths, encoded_output_paths, linked_standard_library_rlibs,
    session_sources,
};
use crate::detect::{SessionOptions, required_capabilities};
use crate::entry::{CallbackReply, HostCallbacks};
use crate::project::{
    ProjectionError, project_unit, synthesize_allocator_shims, synthesize_entry_shim,
    target_descriptor,
};

/// Sentinel indicating that `ProductCode` aborted after reporting a miss or callback error.
#[derive(Clone, Copy, Debug)]
pub struct ProductAbort;

struct VerifiedItem {
    instance_key: String,
    verified_bytes: Vec<u8>,
}

/// Projects, verifies, grant-checks and lowers the current crate unit through `host`.
///
/// # Errors
///
/// Returns `Err(ProductAbort)` when a capability miss was reported or a callback returned an error.
pub fn compile_product_unit(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    args: &[String],
) -> Result<PreparedUnit, ProductAbort> {
    let placeholder_pin = Pin::new(Digest::of(b"adapter-placeholder"));
    let (regular_raw, alloc_raw) = match collect_raw_items(tcx, &placeholder_pin) {
        Ok(pair) => pair,
        Err(error) => {
            send_miss(tcx, host, error.capability());
            return Err(ProductAbort);
        }
    };
    let options = gen_options(tcx.sess);
    let mut bodies = Vec::with_capacity(regular_raw.len() + alloc_raw.len());
    let mut abis = Vec::with_capacity(regular_raw.len() + alloc_raw.len());
    let regular_items = verify_batch(host, regular_raw, options, &mut bodies, &mut abis)?;
    let alloc_items = verify_batch(host, alloc_raw, options, &mut bodies, &mut abis)?;
    let required = check_unit_grants(tcx, host, args, &bodies, &abis)?;
    let primary = primary_capability(&required);
    let regular_objects = generate_regular_objects(tcx, host, &regular_items, options, &primary)?;
    let allocator_object = generate_allocator_object(tcx, host, &alloc_items, options, &primary)?;
    Ok(PreparedUnit {
        regular_objects,
        allocator_object,
    })
}

/// Checks required unit capabilities for a forced `ReferenceCode` launch (D51).
///
/// # Errors
///
/// Returns `Err(ProductAbort)` when any required capability is absent from the active authority view.
pub fn verify_reference_unit_grants(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    args: &[String],
) -> Result<(), ProductAbort> {
    let placeholder_pin = Pin::new(Digest::of(b"adapter-placeholder"));
    let (regular_raw, alloc_raw) = match collect_raw_items(tcx, &placeholder_pin) {
        Ok(pair) => pair,
        Err(error) => {
            return check_unit_grants_with_extra(
                tcx,
                host,
                args,
                &[],
                &[],
                Some(error.capability()),
            )
            .map(drop);
        }
    };
    let options = gen_options(tcx.sess);
    let mut bodies = Vec::with_capacity(regular_raw.len() + alloc_raw.len());
    let mut abis = Vec::with_capacity(regular_raw.len() + alloc_raw.len());
    verify_batch(host, regular_raw, options, &mut bodies, &mut abis)?;
    verify_batch(host, alloc_raw, options, &mut bodies, &mut abis)?;
    check_unit_grants(tcx, host, args, &bodies, &abis).map(drop)
}

fn collect_raw_items(
    tcx: TyCtxt<'_>,
    pin: &Pin,
) -> Result<(Vec<RawInstance>, Vec<RawInstance>), ProjectionError> {
    let mut regular = project_unit(tcx, pin)?;
    if let Some(entry_shim) = synthesize_entry_shim(tcx, pin)? {
        regular.push(entry_shim);
    }
    let alloc = synthesize_allocator_shims(tcx, pin)?;
    Ok((regular, alloc))
}

fn verify_batch(
    host: HostCallbacks,
    items: Vec<RawInstance>,
    options: GenOptions,
    bodies: &mut Vec<InstanceBody>,
    abis: &mut Vec<AbiRecords>,
) -> Result<Vec<VerifiedItem>, ProductAbort> {
    let mut verified = Vec::with_capacity(items.len());
    for raw in items {
        let (item, body, records) = verify_one_item(host, raw, options)?;
        bodies.push(body);
        abis.push(records);
        verified.push(item);
    }
    Ok(verified)
}

fn verify_one_item(
    host: HostCallbacks,
    raw: RawInstance,
    options: GenOptions,
) -> Result<(VerifiedItem, InstanceBody, AbiRecords), ProductAbort> {
    let req = VerifyRequest::Instance {
        body: Box::new(raw.body),
        abis: raw.abis,
        options,
    };
    let CallbackReply::Ok(bytes) = host.verify(&req.encode_bytes()) else {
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
    let pin = Digest::from_hex(&pin_hex)
        .map(Pin::new)
        .map_err(|_| ProductAbort)?;
    let (body, records) = decode_verified(&verified_bytes, &pin).map_err(|_| ProductAbort)?;
    let item = VerifiedItem {
        instance_key,
        verified_bytes,
    };
    Ok((item, body, records))
}

fn check_unit_grants(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    args: &[String],
    bodies: &[InstanceBody],
    abis: &[AbiRecords],
) -> Result<Vec<Capability>, ProductAbort> {
    check_unit_grants_with_extra(tcx, host, args, bodies, abis, None)
}

fn check_unit_grants_with_extra(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    args: &[String],
    bodies: &[InstanceBody],
    abis: &[AbiRecords],
    extra: Option<&Capability>,
) -> Result<Vec<Capability>, ProductAbort> {
    let mut session_options = SessionOptions::from_args(args.to_vec());
    session_options.needs_codegen = tcx.sess.opts.output_types.should_codegen();
    session_options.panic_unwind = tcx.sess.panic_strategy() == PanicStrategy::Unwind;
    let mut required = required_capabilities(&session_options, bodies, abis);
    if let Some(capability) = extra {
        required.push(capability.clone());
    }
    if session_options.needs_codegen && !required.iter().any(|cap| cap.owner() == Owner::Generate) {
        required.push(generate_named_capability("core"));
    }
    required.sort();
    required.dedup();
    let req = VerifyRequest::UnitCapabilities {
        capabilities: required.iter().cloned().map(String::from).collect(),
        outputs: encoded_output_paths(tcx),
        created_outputs: encoded_created_output_paths(tcx),
        standard_library: linked_standard_library_rlibs(tcx),
    };
    match host.verify(&req.encode_bytes()) {
        CallbackReply::Ok(_) => Ok(required),
        CallbackReply::Refuse(missed) => {
            report_refused_capability(tcx, host, &missed);
            Err(ProductAbort)
        }
        CallbackReply::Error => Err(ProductAbort),
    }
}

fn generate_regular_objects(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    items: &[VerifiedItem],
    options: GenOptions,
    capability: &str,
) -> Result<Vec<Vec<u8>>, ProductAbort> {
    if items.is_empty() {
        let triple = target_descriptor(tcx.sess).triple;
        let req = GenerateRequest::Empty {
            triple,
            capability: capability.to_owned(),
        };
        return run_generate(tcx, host, &req).map(|bytes| vec![bytes]);
    }
    let mut objects = Vec::with_capacity(items.len());
    for item in items {
        objects.push(generate_or_read_item(tcx, host, item, options, capability)?);
    }
    Ok(objects)
}

fn generate_or_read_item(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    item: &VerifiedItem,
    options: GenOptions,
    capability: &str,
) -> Result<Vec<u8>, ProductAbort> {
    let read_req = ReadInstanceRequest {
        instance_key: item.instance_key.clone(),
    };
    if let CallbackReply::Ok(cached) = host.read_instance(&read_req.encode_bytes()) {
        return Ok(cached);
    }
    let gen_req = GenerateRequest::Single {
        verified_bytes: item.verified_bytes.clone(),
        options,
        capability: capability.to_owned(),
    };
    let bytes = run_generate(tcx, host, &gen_req)?;
    publish_cached_object(host, &item.instance_key, &bytes)?;
    Ok(bytes)
}

fn generate_allocator_object(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    items: &[VerifiedItem],
    options: GenOptions,
    capability: &str,
) -> Result<Option<Vec<u8>>, ProductAbort> {
    if items.is_empty() {
        return Ok(None);
    }
    let key = allocator_group_key(items);
    let read_req = ReadInstanceRequest {
        instance_key: key.clone(),
    };
    if let CallbackReply::Ok(cached) = host.read_instance(&read_req.encode_bytes()) {
        return Ok(Some(cached));
    }
    let gen_req = GenerateRequest::Merged {
        items: items
            .iter()
            .map(|item| item.verified_bytes.clone())
            .collect(),
        options,
        capability: capability.to_owned(),
    };
    let bytes = run_generate(tcx, host, &gen_req)?;
    publish_cached_object(host, &key, &bytes)?;
    Ok(Some(bytes))
}

fn allocator_group_key(items: &[VerifiedItem]) -> String {
    let mut combined = String::from("allocator-v1");
    for item in items {
        combined.push(':');
        combined.push_str(&item.instance_key);
    }
    Digest::of(combined.as_bytes()).to_hex()
}

fn publish_cached_object(host: HostCallbacks, key: &str, bytes: &[u8]) -> Result<(), ProductAbort> {
    let pub_req = PublishInstanceRequest {
        instance_key: key.to_owned(),
        object_bytes: bytes.to_vec(),
    };
    match host.publish_instance(&pub_req.encode_bytes()) {
        CallbackReply::Error => Err(ProductAbort),
        CallbackReply::Ok(_) | CallbackReply::Refuse(_) => Ok(()),
    }
}

fn run_generate(
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
    req: &GenerateRequest,
) -> Result<Vec<u8>, ProductAbort> {
    match host.generate(&req.encode_bytes()) {
        CallbackReply::Ok(bytes) => Ok(bytes),
        CallbackReply::Refuse(missed) => {
            report_refused_capability(tcx, host, &missed);
            Err(ProductAbort)
        }
        CallbackReply::Error => Err(ProductAbort),
    }
}

fn report_refused_capability(tcx: TyCtxt<'_>, host: HostCallbacks, missed_bytes: &[u8]) {
    let cap = std::str::from_utf8(missed_bytes)
        .ok()
        .and_then(|name| name.parse::<Capability>().ok())
        .unwrap_or_else(|| generate_named_capability("unknown"));
    send_miss(tcx, host, &cap);
}

fn send_miss(tcx: TyCtxt<'_>, host: HostCallbacks, capability: &Capability) {
    let req = ReportMissRequest {
        capability: String::from(capability.clone()),
        sources: session_sources(tcx.sess),
        created_outputs: encoded_created_output_paths(tcx),
    };
    let _ = host.report_miss(&req.encode_bytes());
}

fn primary_capability(required: &[Capability]) -> String {
    required
        .first()
        .cloned()
        .unwrap_or_else(|| generate_named_capability("core"))
        .into()
}

fn gen_options(sess: &Session) -> GenOptions {
    let debug_lines = sess.opts.debuginfo != DebugInfo::None;
    let opt_level = match sess.opts.optimize {
        OptLevel::No => KeyOptLevel::None,
        _ => KeyOptLevel::Speed,
    };
    let verify = sess.verify_llvm_ir();
    GenOptions {
        debug_lines,
        enable_verifier: verify,
        opt_level,
        regalloc_checker: verify,
    }
}
