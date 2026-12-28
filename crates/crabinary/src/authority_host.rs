//! Grant lookup for the current host authority (D20).

use receipt::digest::Digest;
use receipt::grant::Grant;
use receipt::revoke::{Lookup, lookup_in};

pub(crate) fn lookup(grants: &[Grant]) -> (Lookup, bool) {
    let authority = platform::fs::authority_directory();
    let view = lookup_in(authority.as_deref(), grants, &platform::fs::Authority);
    let failed_closed = authority.is_none() || view.revocations_digest == Digest::of(b"unreadable");
    (view, failed_closed)
}
