use std::fmt::Display;
use std::path::Path;

/// Why a gate command ends without success.
#[derive(Debug)]
pub(crate) struct Failure {
    /// 1 for a finding, 2 for a refusal or a tool error.
    pub(crate) code: u8,
    pub(crate) message: String,
}

impl Failure {
    pub(crate) fn finding(message: impl Into<String>) -> Failure {
        Failure {
            code: 1,
            message: message.into(),
        }
    }

    pub(crate) fn tool(message: impl Into<String>) -> Failure {
        Failure {
            code: 2,
            message: message.into(),
        }
    }

    pub(crate) fn at(path: &Path, error: impl Display) -> Failure {
        Failure::tool(format!("{}: {error}", path.display()))
    }
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    std::fs::read(path).map_err(|error| Failure::at(path, error))
}
