use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use crate::revoke::AuthorityHost;

pub static HOST: TestAuthorityHost = TestAuthorityHost;

pub struct TestAuthorityHost;

impl AuthorityHost for TestAuthorityHost {
    fn ensure_owned_private_directory(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn open_private_update_file(&self, path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
    }

    fn create_private_append_file(&self, path: &Path) -> io::Result<File> {
        OpenOptions::new().append(true).create_new(true).open(path)
    }

    fn sync_directory(&self, path: &Path) -> io::Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            OpenOptions::new()
                .write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)?
                .sync_all()
        }
        #[cfg(not(windows))]
        File::open(path)?.sync_all()
    }
}
