//! Clean filesystem snapshot and restoration between crate test lanes (D51).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::failure::Failure;

/// A tar archive of the post-build package tree below a case scratch root.
pub(super) struct CleanTree {
    scratch: PathBuf,
    archive: PathBuf,
    package: PathBuf,
}

fn run_tool(command: &mut Command, context: &Path, name: &str) -> Result<(), Failure> {
    let output = command
        .output()
        .map_err(|error| Failure::at(context, error))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Failure::tool(format!("{name} {}: {stderr}", output.status)));
    }
    Ok(())
}

/// Captures the post-build package directory below `scratch` before the
/// reference test lane mutates it.
pub(super) fn snapshot(scratch: &Path, package_root: &Path) -> Result<CleanTree, Failure> {
    let package = package_root
        .strip_prefix(scratch)
        .map_err(|error| Failure::at(package_root, error))?
        .to_path_buf();
    let archive = scratch.join("clean-package.tar");
    let mut command = Command::new("tar");
    command
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(scratch)
        .arg(&package);
    run_tool(&mut command, &archive, "tar")?;
    Ok(CleanTree {
        scratch: scratch.to_path_buf(),
        archive,
        package,
    })
}

/// Restores the captured package directory to its post-build state before the
/// candidate test lane runs.
pub(super) fn restore(clean: &CleanTree) -> Result<(), Failure> {
    clear_tree(&clean.scratch.join(&clean.package))?;
    let mut command = Command::new("tar");
    command
        .arg("-xf")
        .arg(&clean.archive)
        .arg("-C")
        .arg(&clean.scratch);
    run_tool(&mut command, &clean.archive, "tar")?;
    let _ = std::fs::remove_file(&clean.archive);
    Ok(())
}

fn clear_tree(path: &Path) -> Result<(), Failure> {
    if !path.exists() {
        return Ok(());
    }
    let mut writable = Command::new("chmod");
    writable.args(["-R", "u+w"]).arg(path);
    run_tool(&mut writable, path, "chmod")?;
    std::fs::remove_dir_all(path).map_err(|error| Failure::at(path, error))
}
