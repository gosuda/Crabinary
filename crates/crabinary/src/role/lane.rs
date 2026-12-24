//! Initial generation-lane selection for a compiler role (D18, D22, D51).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::Binding;
use receipt::keys::Pin;
use receipt::keys::UnitKey;

use super::receipts::unit_key_of;

/// The result of evaluating the launch rules for one role process.
pub(crate) struct LaneDecision {
    pub(crate) lane: u8,
    pub(crate) restart: Option<Capability>,
    pub(crate) forced: bool,
    pub(crate) allowed: BTreeSet<Capability>,
    pub(crate) grants: Vec<(Capability, Binding)>,
}

fn effective_grants(pin: Pin) -> (BTreeSet<Capability>, Vec<(Capability, Binding)>, bool) {
    let Ok(grants) = crate::live_grants(pin) else {
        return (BTreeSet::new(), Vec::new(), true);
    };
    let lookup = receipt::revoke::lookup(&grants);
    let fail_closed = lookup.revocations_digest == Digest::of(b"unreadable")
        || lookup.revocations_digest == Digest::of(b"unresolved");
    let allowed = lookup
        .effective
        .iter()
        .map(|grant| grant.capability().clone())
        .collect();
    let grants = lookup
        .effective
        .iter()
        .map(|grant| (grant.capability().clone(), grant.binding().clone()))
        .collect();
    (allowed, grants, fail_closed)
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
    let (allowed, grants) = if candidate.is_some() {
        let allowed =
            super::decode_views(forced_lane)?
                .iter()
                .fold(BTreeSet::new(), |mut allowed, view| {
                    allowed.extend(view.capabilities().iter().cloned());
                    allowed
                });
        let (_, live_grants, _) = effective_grants(pin);
        let grants = live_grants
            .into_iter()
            .filter(|(capability, _)| allowed.contains(capability))
            .collect();
        (allowed, grants)
    } else {
        let (allowed, grants, _) = effective_grants(pin);
        (allowed, grants)
    };
    Ok(LaneDecision {
        lane: forced_lane,
        restart: None,
        forced: true,
        allowed,
        grants,
    })
}

fn restart_hit(unit_key: UnitKey) -> Option<Capability> {
    if std::env::var_os("CRABINARY_ADAPTER_COPY").is_some() {
        return None;
    }
    let store = store::Store::resolved()?;
    let key = store::RecordKey::new(store::RecordKind::Restart, unit_key.digest());
    let entries = store.lookup_restart(key, store::digest_of);
    entries.first().map(|entry| entry.capability().clone())
}

fn unwind_without_grant(args: &[OsString], allowed: &BTreeSet<Capability>) -> Option<Capability> {
    if !panic_unwind(args) {
        return None;
    }
    let capability = "generate.unwind".parse::<Capability>().ok()?;
    (!allowed.contains(&capability)).then_some(capability)
}

fn normal_decision(args: &[OsString], pin: Pin, unit_key: receipt::keys::UnitKey) -> LaneDecision {
    let (allowed, grants, fail_closed) = effective_grants(pin);
    if let Ok(value) = std::env::var("CRABINARY_RESTART")
        && !value.is_empty()
    {
        let restart = value.parse::<Capability>().ok();
        return LaneDecision {
            lane: 1,
            restart,
            forced: false,
            allowed,
            grants: grants.clone(),
        };
    }
    if let Some(capability) = restart_hit(unit_key) {
        return LaneDecision {
            lane: 1,
            restart: Some(capability),
            forced: false,
            allowed,
            grants: grants.clone(),
        };
    }
    if fail_closed {
        return LaneDecision {
            lane: 1,
            restart: None,
            forced: false,
            allowed,
            grants: grants.clone(),
        };
    }
    if let Some(capability) = unwind_without_grant(args, &allowed) {
        return LaneDecision {
            lane: 1,
            restart: Some(capability),
            forced: false,
            allowed,
            grants: grants.clone(),
        };
    }
    let lane = u8::from(output_kind_preclassified(args));
    LaneDecision {
        lane,
        restart: None,
        forced: false,
        allowed,
        grants: grants.clone(),
    }
}

/// Selects the initial lane and the capability set for the role.
pub(crate) fn decide(
    args: &[OsString],
    pin: Pin,
    unit_key: receipt::keys::UnitKey,
) -> Result<LaneDecision, u8> {
    match std::env::var("CRABINARY_RESTART") {
        Ok(value) if value.is_empty() || value.parse::<Capability>().is_err() => {
            return Err(101);
        }
        Ok(_) => return Ok(normal_decision(args, pin, unit_key)),
        Err(std::env::VarError::NotUnicode(_)) => return Err(101),
        Err(std::env::VarError::NotPresent) => {}
    }
    match parse_force()? {
        Some(forced_lane) => forced_decision(pin, forced_lane),
        None => Ok(normal_decision(args, pin, unit_key)),
    }
}

/// Resolves the S1 launch key of this role invocation.
pub(crate) fn key_for(args: &[OsString], pin: Pin) -> Option<receipt::keys::UnitKey> {
    if let Ok(value) = std::env::var("CRABINARY_UNIT_KEY")
        && !value.is_empty()
    {
        return Digest::from_hex(&value).ok().map(UnitKey::new);
    }
    unit_key_of(args, pin)
}

/// The path of the store from the process environment.
pub(crate) fn store_root() -> Option<PathBuf> {
    store::Store::resolve_dir()
}
