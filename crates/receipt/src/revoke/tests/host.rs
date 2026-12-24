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
        File::open(path)?.sync_all()
    }
}
