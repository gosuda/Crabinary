//! The platform implementation of the revocation-authority host port.

use std::fs::File;
use std::io;
use std::path::Path;

use receipt::revoke::AuthorityHost;

/// The revocation-authority host operations of this process.
pub(crate) static PLATFORM_AUTHORITY_HOST: PlatformAuthorityHost = PlatformAuthorityHost;

/// Connects the receipt authority port to platform filesystem primitives.
pub(crate) struct PlatformAuthorityHost;

impl AuthorityHost for PlatformAuthorityHost {
    fn ensure_owned_private_directory(&self, path: &Path) -> io::Result<()> {
        platform::fs::ensure_owned_private_directory(path)
    }

    fn open_private_update_file(&self, path: &Path) -> io::Result<File> {
        platform::fs::open_private_update_file(path)
    }

    fn create_private_append_file(&self, path: &Path) -> io::Result<File> {
        platform::fs::create_private_append_file(path)
    }

    fn sync_directory(&self, path: &Path) -> io::Result<()> {
        platform::fs::sync_directory(path)
    }
}
