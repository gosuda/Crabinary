use std::fs;
use std::io;
use std::mem::DropGuard;
use std::ops::Deref;
use std::path::PathBuf;

pub(crate) fn directory(name: &str) -> io::Result<impl Deref<Target = PathBuf>> {
    let root = std::path::absolute(std::env::temp_dir())?;
    let path = root.join(format!("crab-test-{}-{name}", std::process::id()));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&path)?;
    Ok(DropGuard::new(path, |path| {
        let _ = fs::remove_dir_all(path);
    }))
}
