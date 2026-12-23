//! The candidate view of a gate run and its one decoder (D20, D51).

use std::ffi::OsStr;
use std::io::Read;

use serde::{Deserialize, Serialize};

use crate::canonical::{self, CanonicalError};
use crate::capability::Capability;
use crate::lane::{FrontLane, GenerationLane, LaneReason};

const DESCRIPTOR_VARIABLE: &str = "CRABINARY_CANDIDATE_FD";

/// Why no candidate view exists.
#[derive(Debug)]
pub enum CandidateError {
    /// `OwnFront` with `ReferenceCode` (Architecture lane rule 1).
    Lanes,
    /// `CRABINARY_CANDIDATE_FD` is absent or is not `0`.
    Descriptor,
    /// Standard input cannot be read.
    Read(std::io::Error),
    /// The input is not one line that ends in a line feed.
    Line,
    /// The line is not a canonical candidate record.
    Record(CanonicalError),
    /// `front` is not `ReferenceFront`.
    Front,
    /// `lane` differs from the forced lane.
    Lane,
    /// `capabilities` is not strictly increasing.
    Order,
}

impl std::fmt::Display for CandidateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CandidateError::Lanes => f.write_str("OwnFront cannot use ReferenceCode"),
            CandidateError::Descriptor => write!(f, "{DESCRIPTOR_VARIABLE} is not 0"),
            CandidateError::Read(error) => write!(f, "candidate record read failed: {error}"),
            CandidateError::Line => f.write_str("candidate record is not one line"),
            CandidateError::Record(error) => write!(f, "candidate record: {error}"),
            CandidateError::Front => f.write_str("candidate front is not ReferenceFront"),
            CandidateError::Lane => f.write_str("candidate lane differs from the forced lane"),
            CandidateError::Order => f.write_str("candidate set is not strictly increasing"),
        }
    }
}

impl std::error::Error for CandidateError {}

/// The authority of one candidate call. It is never a grant.
#[derive(Clone, Debug)]
pub struct CandidateView {
    capability: Capability,
    front: FrontLane,
    lane: GenerationLane,
    capabilities: Vec<Capability>,
}

impl CandidateView {
    /// The constructor for `gate`.
    ///
    /// # Errors
    ///
    /// [`CandidateError::Lanes`] for `OwnFront` with `ReferenceCode`.
    pub fn new(
        capability: Capability,
        front: FrontLane,
        lane: GenerationLane,
        mut capabilities: Vec<Capability>,
    ) -> Result<CandidateView, CandidateError> {
        if front == FrontLane::OwnFront && lane != GenerationLane::ProductCode {
            return Err(CandidateError::Lanes);
        }
        capabilities.sort_unstable();
        capabilities.dedup();
        Ok(CandidateView {
            capability,
            front,
            lane,
            capabilities,
        })
    }

    /// The capability of this view.
    #[must_use]
    pub fn capability(&self) -> &Capability {
        &self.capability
    }

    /// The forced front lane.
    #[must_use]
    pub fn front(&self) -> &FrontLane {
        &self.front
    }

    /// The forced generation lane.
    #[must_use]
    pub fn lane(&self) -> &GenerationLane {
        &self.lane
    }

    /// The candidate capability set, sorted and distinct.
    #[must_use]
    pub fn capabilities(&self) -> &[Capability] {
        &self.capabilities
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    capabilities: Vec<Capability>,
    capability: Capability,
    front: String,
    lane: String,
}

/// Decodes the candidate record on standard input. Only the forced compiler
/// entry may call this, with the lane it was forced to.
///
/// # Errors
///
/// The descriptor, the line or the record is rejected.
pub fn decode_candidate(forced: &GenerationLane) -> Result<Vec<CandidateView>, CandidateError> {
    let descriptor = std::env::var_os(DESCRIPTOR_VARIABLE);
    decode(descriptor.as_deref(), std::io::stdin().lock(), forced)
}

fn decode(
    descriptor: Option<&OsStr>,
    mut input: impl Read,
    forced: &GenerationLane,
) -> Result<Vec<CandidateView>, CandidateError> {
    if descriptor != Some(OsStr::new("0")) {
        return Err(CandidateError::Descriptor);
    }
    let mut bytes = Vec::new();
    input
        .read_to_end(&mut bytes)
        .map_err(CandidateError::Read)?;
    let record = parse(&bytes)?;
    validate(&record, forced)?;
    let front = FrontLane::ReferenceFront {
        reason: LaneReason::new("forced").ok_or(CandidateError::Front)?,
    };
    let views = record.capabilities.iter().map(|capability| CandidateView {
        capability: capability.clone(),
        front: front.clone(),
        lane: forced.clone(),
        capabilities: record.capabilities.clone(),
    });
    Ok(views.collect())
}

fn parse(bytes: &[u8]) -> Result<Record, CandidateError> {
    let line = bytes.strip_suffix(b"\n").ok_or(CandidateError::Line)?;
    if line.contains(&b'\n') {
        return Err(CandidateError::Line);
    }
    canonical::from_slice(line).map_err(CandidateError::Record)
}

fn validate(record: &Record, forced: &GenerationLane) -> Result<(), CandidateError> {
    if record.front != "ReferenceFront" {
        return Err(CandidateError::Front);
    }
    let lane = match forced {
        GenerationLane::ProductCode => "ProductCode",
        GenerationLane::ReferenceCode { .. } => "ReferenceCode",
    };
    if record.lane != lane {
        return Err(CandidateError::Lane);
    }
    if !record.capabilities.is_sorted_by(|left, right| left < right) {
        return Err(CandidateError::Order);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
