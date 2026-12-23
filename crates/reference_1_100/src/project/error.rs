//! Why one compiler item could not be projected to B5.

/// A projection failure with its source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectError {
    /// The reference could not provide a layout or ABI record.
    Reference(String),
    /// A construct has no B5 form in this stage.
    Unsupported(&'static str),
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
