//! Front and generation lanes.

use serde::{Deserialize, Serialize};

use crate::capability::Capability;

/// Why a lane was selected. It is never empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LaneReason(Box<str>);

impl LaneReason {
    /// Returns the reason, or `None` for an empty string.
    #[must_use]
    pub fn new(reason: &str) -> Option<LaneReason> {
        (!reason.is_empty()).then(|| LaneReason(reason.into()))
    }

    /// The reason text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for LaneReason {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        LaneReason::new(&text).ok_or("empty lane reason")
    }
}

impl From<LaneReason> for String {
    fn from(reason: LaneReason) -> String {
        reason.0.into()
    }
}

/// The front lane of a unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "lane")]
pub enum FrontLane {
    /// The own stages run.
    OwnFront,
    /// The reference front end runs.
    ReferenceFront {
        /// Why the reference runs.
        reason: LaneReason,
    },
}

/// The generation lane of a unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "lane")]
pub enum GenerationLane {
    /// The product generator runs.
    ProductCode,
    /// The reference generator runs.
    ReferenceCode {
        /// Why the reference runs.
        reason: LaneReason,
        /// The capability that caused it, when there is one.
        capability: Option<Capability>,
    },
}
