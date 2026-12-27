use std::fs;
use std::io;
use std::mem::DropGuard;
use std::ops::Deref;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;

pub(crate) fn directory(name: &str) -> io::Result<impl Deref<Target = PathBuf>> {
    let root = std::path::absolute(std::env::temp_dir())?;
    let path = root.join(format!("crab-test-{}-{name}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    Ok(DropGuard::new(path, |path| {
        let _ = fs::remove_dir_all(path);
    }))
}
