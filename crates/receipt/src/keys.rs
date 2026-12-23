//! The pin and the unit key.

use serde::{Deserialize, Serialize};

use crate::digest::Digest;

/// The pin digest of D38. A key, grant or record holds the pin it was made under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Pin(Digest);

impl Pin {
    /// Returns the pin with this digest.
    #[must_use]
    pub fn new(digest: Digest) -> Pin {
        Pin(digest)
    }

    /// The pin digest.
    #[must_use]
    pub fn digest(self) -> Digest {
        self.0
    }
}

/// The launch key of a unit (D51).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UnitKey(Digest);

impl UnitKey {
    /// Returns the key with this digest.
    #[must_use]
    pub fn new(digest: Digest) -> UnitKey {
        UnitKey(digest)
    }

    /// The key digest.
    #[must_use]
    pub fn digest(self) -> Digest {
        self.0
    }
}
