//! Pass A consumes local-use facts, not a borrowed MIR body, from a development build.
//! Its visitor sees locals through statements, terminators and debug places only. The key
//! covers their fresh, post-inlining MIR and declaration order, not the harness's crate ID.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crabinary_engine::adapter::{
    CodegenPath, CompileUnitRequest, MirQueryReport, PassMask, SnapshotHash,
};
use crabinary_engine::error::CrabinaryError;
use crabinary_engine::wire::{WireReader, WireWriter};
use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::stable_hash::{StableHash, StableHasher};
use rustc_hir::def_id::LocalDefId;
use rustc_index::IndexVec;
use rustc_middle::mir::Body;
use rustc_middle::ty::TyCtxt;
use rustc_structures::CrateType;

use super::{LocalUsage, LocalUses};
use crate::options::invalid;

struct Record {
    input: [u8; 16],
    uses: Vec<u8>,
}

type Records = BTreeMap<String, Record>;

struct Queries {
    context: SnapshotHash,
    prior: Records,
    fresh: Records,
    report: MirQueryReport,
}

static ACTIVE: Mutex<Option<Queries>> = Mutex::new(None);

/// `COMPILE_LOCK` serializes invocations; rustc may evaluate providers on several threads.
pub(crate) struct QuerySession;

impl QuerySession {
    pub(crate) fn begin(req: &CompileUnitRequest<'_>) -> Result<Self, CrabinaryError> {
        let mut state = ACTIVE
            .lock()
            .map_err(|_| invalid("MIR query cache unavailable"))?;
        if !req.check_only
            && matches!(req.codegen_path, CodegenPath::DevPolicy { passes, .. } if passes.contains(PassMask::PASS_A))
        {
            let mut bytes = Vec::new();
            let mut writer = WireWriter::new(&mut bytes);
            writer.write_str("rustc-1.100.1/local-uses/v1")?;
            writer.write_str(req.crate_name)?;
            writer.write_str(req.crate_root)?;
            req.codegen_path.encode(&mut writer);
            let context = SnapshotHash::hash_bytes(&bytes);
            let prior = req
                .dev_queries
                .and_then(|records| decode(records.0, context))
                .unwrap_or_default();
            *state = Some(Queries {
                context,
                prior,
                fresh: Records::new(),
                report: MirQueryReport::default(),
            });
        }
        Ok(Self)
    }

    pub(crate) fn finish(self) -> Result<MirQueryReport, CrabinaryError> {
        let state = ACTIVE
            .lock()
            .map_err(|_| invalid("MIR query cache unavailable"))?
            .take();
        drop(self);
        let Some(Queries {
            context,
            fresh,
            mut report,
            ..
        }) = state
        else {
            return Ok(MirQueryReport::default());
        };
        if !fresh.is_empty() {
            let mut writer = WireWriter::new(&mut report.records);
            context.encode(&mut writer);
            for (path, result) in fresh {
                writer.write_str(&path)?;
                writer.write_raw(&result.input);
                writer.write_bytes(&result.uses)?;
            }
            SnapshotHash::hash_bytes(writer.as_bytes()).encode(&mut writer);
        }
        report.reused.sort_unstable();
        report.computed.sort_unstable();
        Ok(report)
    }
}

impl Drop for QuerySession {
    fn drop(&mut self) {
        if let Ok(mut state) = ACTIVE.lock() {
            *state = None;
        }
    }
}

fn decode(bytes: &[u8], context: SnapshotHash) -> Option<Records> {
    let (payload, checksum) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
    if SnapshotHash::hash_bytes(payload).as_bytes() != checksum {
        return None;
    }
    let mut reader = WireReader::new(payload);
    if SnapshotHash::decode(&mut reader).ok()? != context {
        return None;
    }
    let mut prior = Records::new();
    while !reader.is_empty() {
        let path = reader.read_str().ok()?;
        let input = reader.read_array().ok()?;
        let uses = reader.read_bytes().ok()?;
        if uses
            .iter()
            .any(|bits| bits & 0xc0 != 0 || bits & 3 == 3 || bits & 0x0c == 0x0c)
            || prior
                .insert(
                    path.to_owned(),
                    Record {
                        input,
                        uses: uses.to_vec(),
                    },
                )
                .is_some()
        {
            return None;
        }
    }
    Some(prior)
}

impl LocalUsage {
    fn pack(&self) -> u8 {
        let count = |n: usize| u8::from(n > 0) + u8::from(n > 1);
        count(self.reads)
            | (count(self.writes) << 2)
            | (u8::from(self.debug) << 4)
            | (u8::from(self.address_or_projection) << 5)
    }

    fn unpack(bits: u8) -> Self {
        Self {
            reads: usize::from(bits & 3),
            writes: usize::from((bits >> 2) & 3),
            debug: bits & 16 != 0,
            address_or_projection: bits & 32 != 0,
        }
    }
}

fn input_key(tcx: TyCtxt<'_>, body: &Body<'_>) -> [u8; 16] {
    let mut hasher = StableHasher::new();
    tcx.with_stable_hashing_context(|mut hcx| {
        hcx.while_hashing_spans(false, |hcx| {
            tcx.sess.opts.edition.stable_hash(hcx, &mut hasher);
            body.arg_count.stable_hash(hcx, &mut hasher);
            body.local_decls.stable_hash(hcx, &mut hasher);
            body.basic_blocks.stable_hash(hcx, &mut hasher);
            body.var_debug_info.stable_hash(hcx, &mut hasher);
        });
    });
    let fingerprint: Fingerprint = hasher.finish();
    fingerprint.to_le_bytes()
}

pub(super) fn local_uses(tcx: TyCtxt<'_>, did: LocalDefId, body: &Body<'_>) -> LocalUses {
    let harness = tcx.sess.opts.test;
    if !harness && tcx.crate_types() != [CrateType::Rlib] {
        return LocalUses::analyze(body);
    }
    let path = tcx.def_path_str(did);
    let input = input_key(tcx, body);
    let Ok(mut active) = ACTIVE.lock() else {
        return LocalUses::analyze(body);
    };
    let Some(state) = active.as_mut() else {
        return LocalUses::analyze(body);
    };
    if harness
        && let Some(record) = state.prior.remove(&path)
        && record.input == input
        && record.uses.len() == body.local_decls.len()
    {
        let uses = IndexVec::from_iter(record.uses.into_iter().map(LocalUsage::unpack));
        state.report.reused.push(path);
        return LocalUses(uses);
    }
    let uses = LocalUses::analyze(body);
    if !harness {
        let packed = uses.0.iter().map(LocalUsage::pack).collect();
        state.fresh.insert(
            path.clone(),
            Record {
                input,
                uses: packed,
            },
        );
    }
    state.report.computed.push(path);
    uses
}
