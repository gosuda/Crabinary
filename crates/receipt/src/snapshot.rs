//! Saved and unsaved snapshots (D12, D56).

use std::marker::PhantomData;

use serde::{Deserialize, Serialize};

use crate::digest::Digest;

/// The origin of bytes on disk. It has no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {}

/// The origin of unsaved editor text. It has no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsaved {}

mod sealed {
    pub trait Sealed {}
}

/// The origin of a snapshot: [`Saved`] or [`Unsaved`].
pub trait Origin: sealed::Sealed {
    /// The name of the origin in a receipt.
    const LABEL: &'static str;
}

impl sealed::Sealed for Saved {}
impl sealed::Sealed for Unsaved {}

impl Origin for Saved {
    const LABEL: &'static str = "Saved";
}

impl Origin for Unsaved {
    const LABEL: &'static str = "Unsaved";
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
#[serde(bound = "O: Origin")]
struct Label<O: Origin>(PhantomData<O>);

impl<O: Origin> Clone for Label<O> {
    fn clone(&self) -> Self {
        Label(PhantomData)
    }
}

impl<O: Origin> TryFrom<String> for Label<O> {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text == O::LABEL {
            Ok(Label(PhantomData))
        } else {
            Err("snapshot origin differs")
        }
    }
}

impl<O: Origin> From<Label<O>> for String {
    fn from(_: Label<O>) -> String {
        O::LABEL.to_owned()
    }
}

/// One input of a request: its path and digest, typed by origin.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(bound = "O: Origin")]
pub struct Snapshot<O: Origin> {
    path: String,
    digest: Digest,
    origin: Label<O>,
}

impl<O: Origin> Snapshot<O> {
    /// Returns the snapshot of the input at `path`.
    #[must_use]
    pub fn new(path: String, digest: Digest) -> Snapshot<O> {
        Snapshot {
            path,
            digest,
            origin: Label(PhantomData),
        }
    }

    /// The input path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The input digest.
    #[must_use]
    pub fn digest(&self) -> Digest {
        self.digest
    }
}
