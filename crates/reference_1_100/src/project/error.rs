//! Why one compiler item could not be projected to B5.

use receipt::capability::{Capability, capability_for_generate_construct};

/// A projection failure with its source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectError {
    /// The reference could not provide a layout or ABI record.
    Reference(String),
    /// A construct has no B5 form in this stage. The string is a construct
    /// name from the receipt construct table where one exists; a string
    /// absent from the table maps to `generate.unknown` (D45).
    Unsupported(&'static str),
}

impl ProjectError {
    /// The `generate.*` capability required by this failure: the named
    /// capability of its construct, or `generate.unknown` (D45).
    #[must_use]
    pub fn capability(&self) -> Capability {
        match self {
            ProjectError::Unsupported(construct) => capability_for_generate_construct(construct),
            ProjectError::Reference(_) => capability_for_generate_construct("unknown"),
        }
    }
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectError::Reference(message) => formatter.write_str(message),
            ProjectError::Unsupported(what) => write!(formatter, "unsupported projection: {what}"),
        }
    }
}

impl std::error::Error for ProjectError {}
