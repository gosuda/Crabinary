use generate::{CodeRecord, Generator, empty_record};
use instance::callback::GenerateRequest;
use instance::key::Options as GenOptions;
use instance::record::decode as decode_verified;
use receipt::capability::{Capability, generate_named_capability};
use receipt::keys::Pin;

use super::super::abi::CallbackOutcome;
use super::{FailureKind, RoleState, parse_capability_or_unknown};

pub(super) fn handle_generate(state: &mut RoleState, packet: GenerateRequest) -> CallbackOutcome {
    let (GenerateRequest::Single { capability, .. }
    | GenerateRequest::Merged { capability, .. }
    | GenerateRequest::Empty { capability, .. }) = &packet;
    let cap = parse_capability_or_unknown(capability);
    let mut generator = std::mem::take(&mut state.generator);
    if let Err(missed) = state.check_grant(&cap) {
        return CallbackOutcome::Refuse(String::from(missed).into_bytes());
    }
    state.active_capability = Some(cap);
    let result = lower_packet(state.pin, packet, &mut generator);
    state.active_capability = None;
    match result {
        Ok(Ok(bytes)) => {
            state.generator = generator;
            CallbackOutcome::Ok(bytes)
        }
        Ok(Err(missed)) => CallbackOutcome::Refuse(String::from(missed).into_bytes()),
        Err(()) => {
            state.failure = Some(FailureKind::VerifyFailed);
            CallbackOutcome::Error
        }
    }
}

fn lower_packet(
    pin: Pin,
    packet: GenerateRequest,
    generator: &mut Generator,
) -> Result<Result<Vec<u8>, Capability>, ()> {
    match packet {
        GenerateRequest::Single {
            verified_bytes,
            options,
            ..
        } => {
            let (body, abis) = decode_verified(&verified_bytes, &pin).map_err(|_| ())?;
            drop(verified_bytes);
            let record = generator.generate(&body, abis, options);
            drop(body);
            Ok(record.and_then(|rec| emit_record(&rec)))
        }
        GenerateRequest::Merged { items, options, .. } => {
            lower_merged(pin, items, options, generator)
        }
        GenerateRequest::Empty { triple, .. } => {
            Ok(empty_record(&triple).and_then(|rec| emit_record(&rec)))
        }
    }
}

fn lower_merged(
    pin: Pin,
    items: Vec<Vec<u8>>,
    options: GenOptions,
    generator: &mut Generator,
) -> Result<Result<Vec<u8>, Capability>, ()> {
    let mut records = Vec::with_capacity(items.len());
    for verified_bytes in items {
        let (body, abis) = decode_verified(&verified_bytes, &pin).map_err(|_| ())?;
        drop(verified_bytes);
        match generator.generate(&body, abis, options) {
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
