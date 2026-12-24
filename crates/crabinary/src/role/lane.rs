//! Initial generation-lane selection for a compiler role (D18, D22, D51).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;

use receipt::capability::Capability;
use receipt::keys::Pin;

use super::receipts::unit_key_of;

/// The result of evaluating the launch rules for one role process.
pub(crate) struct LaneDecision {
    pub(crate) lane: u8,
    pub(crate) restart: Option<Capability>,
    pub(crate) forced: bool,
    pub(crate) allowed: BTreeSet<Capability>,
}

fn effective_grants(pin: Pin) -> BTreeSet<Capability> {
    let Ok(grants) = crate::live_grants(pin) else {
        return BTreeSet::new();
    };
    receipt::revoke::lookup(&grants)
        .effective
        .iter()
        .map(|grant| grant.capability().clone())
        .collect()
}

fn parse_force() -> Result<Option<u8>, u8> {
    match std::env::var_os("CRABINARY_FORCE_LANE") {
        None => Ok(None),
        Some(value) if value.is_empty() => Ok(None),
        Some(value) => match value.to_str() {
            Some("ProductCode") => Ok(Some(0)),
            Some("ReferenceCode") => Ok(Some(1)),
            _ => Err(101),
        },
    }
}

fn codegen_value(args: &[OsString], key: &str) -> Option<String> {
    let joined = format!("{key}=");
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if let Some(value) = text
            .strip_prefix("-C")
            .and_then(|value| value.strip_prefix(&joined))
        {
            return Some(value.to_owned());
        }
        if let Some(value) = text
            .strip_prefix("--codegen")
            .and_then(|value| value.strip_prefix(&joined))
        {
            return Some(value.to_owned());
        }
        if matches!(text, "-C" | "--codegen")
            && let Some(value) = rest.next().and_then(|value| value.to_str())
            && let Some(value) = value.strip_prefix(&joined)
        {
            return Some(value.to_owned());
        }
    }
    None
}

fn panic_unwind(args: &[OsString]) -> bool {
    codegen_value(args, "panic").as_deref() != Some("abort")
}

fn output_kind_preclassified(args: &[OsString]) -> bool {
    let values: Vec<&str> = args
        .iter()
        .filter_map(|arg| arg.to_str())
        .filter_map(|arg| arg.strip_prefix("--emit="))
        .chain(
            args.windows(2)
                .filter(|pair| pair[0] == "--emit")
                .filter_map(|pair| pair[1].to_str()),
        )
        .collect();
    values.iter().any(|value| {
        value.split(',').any(|entry| {
            let kind = entry.split('=').next().unwrap_or_default();
            matches!(kind, "obj" | "asm" | "llvm-bc" | "llvm-ir" | "mir")
        })
    })
}

fn forced_decision(pin: Pin, forced_lane: u8) -> Result<LaneDecision, u8> {
    let candidate = std::env::var_os("CRABINARY_CANDIDATE_FD");
    if forced_lane == 0 && candidate.is_none() {
        return Err(101);
    }
    let allowed = if candidate.is_some() {
        super::decode_views(forced_lane)?
            .first()
            .map_or_default(|view| view.capabilities().iter().cloned().collect())
    } else {
        effective_grants(pin)
    };
    Ok(LaneDecision {
        lane: forced_lane,
        restart: None,
        forced: true,
        allowed,
    })
}

fn normal_decision(args: &[OsString], pin: Pin, unit_key: receipt::keys::UnitKey) -> LaneDecision {
    let allowed = effective_grants(pin);
    if let Ok(value) = std::env::var("CRABINARY_RESTART")
        && !value.is_empty()
    {
        let restart = value.parse::<Capability>().ok();
        return LaneDecision {
            lane: 1,
            restart,
            forced: false,
            allowed,
        };
    }
    if std::env::var_os("CRABINARY_ADAPTER_COPY").is_none()
        && let Some(store) = store::Store::resolved()
    {
        let key = store::RecordKey::new(store::RecordKind::Restart, unit_key.digest());
        let entries = store.lookup_restart(key, store::digest_of);
        if let Some(entry) = entries.first() {
            return LaneDecision {
                lane: 1,
                restart: Some(entry.capability().clone()),
                forced: false,
                allowed,
            };
        }
    }
    if panic_unwind(args)
        && let Ok(capability) = "generate.unwind".parse::<Capability>()
        && !allowed.contains(&capability)
    {
        return LaneDecision {
            lane: 1,
            restart: Some(capability),
            forced: false,
            allowed,
        };
    }
    let lane = u8::from(output_kind_preclassified(args));
    LaneDecision {
        lane,
        restart: None,
        forced: false,
        allowed,
    }
}

/// Selects the initial lane and the capability set for the role.
pub(crate) fn decide(
    args: &[OsString],
    pin: Pin,
    unit_key: receipt::keys::UnitKey,
) -> Result<LaneDecision, u8> {
    match parse_force()? {
        Some(forced_lane) => forced_decision(pin, forced_lane),
        None => Ok(normal_decision(args, pin, unit_key)),
    }
}

/// Resolves the S1 launch key of this role invocation.
pub(crate) fn key_for(args: &[OsString], pin: Pin) -> Option<receipt::keys::UnitKey> {
    unit_key_of(args, pin)
}

/// The path of the store from the process environment.
pub(crate) fn store_root() -> Option<PathBuf> {
    store::Store::resolve_dir()
}
