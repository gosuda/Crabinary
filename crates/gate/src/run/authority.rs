//! Shipped D38/D40 authority promotion and verification for `gate run`.

use std::collections::BTreeMap;
use std::path::Path;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, GrantTable};
use receipt::keys::Pin;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::{Prepared, Request, SCRATCH_TABLE};
use crate::compare::{Gate, GatePass, differences, write_packaging};
use crate::failure::{Failure, read};
use crate::reconcile::{
    Authority, VERSIONS, check_packaging, committed, private_authority, private_table, replace,
};

#[cfg(test)]
mod tests;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CommittedRow {
    binding: Binding,
    capability: Capability,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CommittedTable {
    rows: Vec<CommittedRow>,
}

struct LoadedAuthority {
    authority: Authority,
    epochs: BTreeMap<Capability, u64>,
    table: CommittedTable,
    version: String,
}

fn canonical_json<T: DeserializeOwned + Serialize>(path: &Path) -> Result<T, Failure> {
    canonical::from_slice(&read(path)?).map_err(|error| Failure::at(path, error))
}

fn load_committed_table(path: &Path) -> Result<CommittedTable, Failure> {
    let table: CommittedTable = canonical_json(path)?;
    let ordered = table.rows.is_sorted_by(|left, right| {
        (&left.capability, left.binding.target()) < (&right.capability, right.binding.target())
    });
    if !ordered {
        return Err(Failure::at(
            path,
            "grant table rows are not strictly increasing by capability and target",
        ));
    }
    Ok(table)
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    if read(path)? != bytes {
        replace(path, bytes)?;
    }
    Ok(())
}

/// The binding of the row in the private copy of the committed table (D40).
/// Only a capability with such a row is qualified in verification.
pub(super) fn committed_binding(request: &Request<'_>, target: &str) -> Result<Binding, Failure> {
    let path = private_table(request.root)?;
    find_target_row(&load_committed_table(&path)?, &request.capability, target)
}

fn find_target_row(
    table: &CommittedTable,
    capability: &Capability,
    target: &str,
) -> Result<Binding, Failure> {
    table
        .rows
        .iter()
        .find(|row| &row.capability == capability && row.binding.target() == target)
        .map(|row| row.binding.clone())
        .ok_or_else(|| {
            let name = String::from(capability.clone());
            Failure::tool(format!("{name} has no committed row to verify"))
        })
}

fn stage_version(root: &Path, capability: &Capability) -> Result<String, Failure> {
    let path = root.join(VERSIONS);
    let versions: BTreeMap<String, String> = canonical_json(&path)?;
    let owner = capability.owner().name();
    versions
        .get(owner)
        .cloned()
        .ok_or_else(|| Failure::tool(format!("owner {owner} has no stage version")))
}

fn load_authority(
    root: &Path,
    capability: &Capability,
    authority: Authority,
) -> Result<LoadedAuthority, Failure> {
    let version = stage_version(root, capability)?;
    let epochs = canonical_json(&authority.epochs)?;
    let table = load_committed_table(&authority.table)?;
    Ok(LoadedAuthority {
        authority,
        epochs,
        table,
        version,
    })
}

fn build_binding(prepared: &Prepared, pin: Pin, version: String, epoch: u64) -> Binding {
    Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        prepared.corpus.manifest,
        prepared.corpus.population,
        version,
        epoch,
    )
}

fn prospective_epoch(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: Pin,
    loaded: &LoadedAuthority,
) -> Result<u64, Failure> {
    let Some(&stored) = loaded.epochs.get(&request.capability) else {
        return Ok(1);
    };
    let unchanged = build_binding(prepared, pin, loaded.version.clone(), stored);
    let live = loaded
        .table
        .rows
        .iter()
        .any(|row| row.capability == request.capability && row.binding == unchanged);
    if live {
        return Ok(stored);
    }
    stored
        .checked_add(1)
        .ok_or_else(|| Failure::tool("binding epoch overflow"))
}

fn close_gate(
    mut gate: Gate<crate::compare::Running>,
    prepared: &Prepared,
) -> Result<GatePass, Failure> {
    let found = differences(&prepared.pairs);
    let closed = if found.is_empty() {
        for pair in &prepared.pairs {
            gate.agree(&pair.id);
        }
        gate.close()
    } else {
        Err(Box::new(gate.differ(&found)))
    };
    closed.map_err(|failed| Failure::finding(failed.state.reason))
}

fn fixture_pass(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<GatePass, Failure> {
    let gate = Gate::open(
        request.capability.clone(),
        pin,
        &prepared.corpus,
        BOOTSTRAP_TARGET,
    );
    close_gate(gate, prepared)
}

fn bound_pass(
    request: &Request<'_>,
    prepared: &Prepared,
    binding: Binding,
) -> Result<GatePass, Failure> {
    let gate = Gate::open_bound(request.capability.clone(), binding, &prepared.corpus);
    close_gate(gate, prepared)
}

fn write_authority(
    root: &Path,
    mut loaded: LoadedAuthority,
    pass: &GatePass,
    epoch: u64,
    packaging: bool,
) -> Result<(), Failure> {
    loaded.epochs.insert(pass.capability().clone(), epoch);
    let epoch_bytes = canonical::to_vec(&loaded.epochs)
        .map_err(|error| Failure::at(&loaded.authority.epochs, error))?;
    write_if_changed(&loaded.authority.epochs, &epoch_bytes)?;
    let rows = loaded
        .table
        .rows
        .into_iter()
        .map(|row| (row.capability, row.binding))
        .chain([(pass.capability().clone(), pass.binding().clone())]);
    let table_bytes = GrantTable::new(rows)
        .to_vec()
        .map_err(|error| Failure::at(&loaded.authority.table, error))?;
    write_if_changed(&loaded.authority.table, &table_bytes)?;
    if packaging {
        write_packaging(root, &table_bytes)?;
    }
    Ok(())
}

pub(super) fn promote(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<(), Failure> {
    if !prepared.shipped {
        let table = fixture_pass(request, prepared, pin)?.table()?;
        let path = prepared.directory.join(SCRATCH_TABLE);
        return std::fs::write(&path, table).map_err(|error| Failure::at(&path, error));
    }
    promote_shipped(request, prepared, pin)
}

fn promote_shipped(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<(), Failure> {
    let authority = committed(request.root);
    let packaging = std::env::var_os("CRABINARY_ADAPTER_PATH").is_some();
    if packaging {
        check_packaging(&authority)?;
    }
    let loaded = load_authority(request.root, &request.capability, authority)?;
    let epoch = prospective_epoch(request, prepared, pin, &loaded)?;
    let binding = build_binding(prepared, pin, loaded.version.clone(), epoch);
    let pass = bound_pass(request, prepared, binding)?;
    write_authority(request.root, loaded, &pass, epoch, packaging)
}

pub(super) fn verify_authority(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: Pin,
) -> Result<(), Failure> {
    if !prepared.shipped {
        return verify_fixture(request, prepared, pin);
    }
    verify_shipped(request, prepared, pin)
}

fn verify_fixture(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<(), Failure> {
    let expected = committed_binding(request, BOOTSTRAP_TARGET)?;
    if *fixture_pass(request, prepared, pin)?.binding() != expected {
        return Err(Failure::finding(
            "the committed grant row differs from the gate pass",
        ));
    }
    Ok(())
}

fn verify_shipped(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<(), Failure> {
    let copy = private_authority(request.root)?;
    let loaded = load_authority(request.root, &request.capability, copy)?;
    let expected = find_target_row(&loaded.table, &request.capability, BOOTSTRAP_TARGET)?;
    let Some(&stored_epoch) = loaded.epochs.get(&request.capability) else {
        return Err(Failure::finding(
            "the committed grant row has no explicit epoch",
        ));
    };
    let binding = build_binding(prepared, pin, loaded.version, stored_epoch);
    let pass = bound_pass(request, prepared, binding)?;
    if *pass.binding() != expected {
        return Err(Failure::finding(
            "the committed grant row differs from the gate pass",
        ));
    }
    Ok(())
}
