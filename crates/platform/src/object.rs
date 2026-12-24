//! Host object-inspection primitives.

use std::io;
use std::path::Path;

/// The non-empty strings of the `.comment` section of one ELF object.
///
/// This is the bootstrap Linux inspection implementation. It does not claim
/// Mach-O or COFF producer-comment support.
///
/// # Errors
///
/// Returns the host error when the inspection tool cannot run, or when it
/// rejects the object.
#[cfg(target_os = "linux")]
pub fn elf_comment_strings(object: &Path) -> io::Result<Vec<String>> {
    let output = std::process::Command::new("readelf")
        .args(["-p", ".comment"])
        .arg(object)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(output.status.to_string()));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(']').map(|(_, text)| text.trim().to_owned()))
        .filter(|text| !text.is_empty())
        .collect())
}

/// The non-empty strings of the `.comment` section of one ELF object.
///
/// This is the bootstrap Linux inspection implementation. It does not claim
/// Mach-O or COFF producer-comment support.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no ELF object-inspection
/// implementation.
#[cfg(not(target_os = "linux"))]
pub fn elf_comment_strings(object: &Path) -> io::Result<Vec<String>> {
    let _ = object;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use std::path::PathBuf;

    #[cfg(target_os = "linux")]
    use super::elf_comment_strings;

    #[cfg(target_os = "linux")]
    #[test]
    fn elf_comment_strings_returns_each_authored_comment() {
        check_elf_comment_strings_returns_each_authored_comment();
    }

    #[cfg(target_os = "linux")]
    fn check_elf_comment_strings_returns_each_authored_comment() {
        let root = object_root("comments");
        std::fs::create_dir_all(&root).unwrap();
        let assembly = root.join("comment.s");
        let object = root.join("comment.o");
        std::fs::write(
            &assembly,
            ".section .comment\n.asciz \"platform-test-alpha\"\n.asciz \"platform-test-beta\"\n",
        )
        .unwrap();
        let assembled = std::process::Command::new("cc")
            .arg("-c")
            .arg(&assembly)
            .arg("-o")
            .arg(&object)
            .status()
            .unwrap();
        assert!(assembled.success());

        let found = elf_comment_strings(&object).unwrap();

        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(found, ["platform-test-alpha", "platform-test-beta"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_object_rejected_by_the_inspection_tool_is_an_error() {
        check_an_object_rejected_by_the_inspection_tool_is_an_error();
    }

    #[cfg(target_os = "linux")]
    fn check_an_object_rejected_by_the_inspection_tool_is_an_error() {
        let root = object_root("rejected");
        std::fs::create_dir_all(&root).unwrap();
        let object = root.join("not-an-object.o");
        std::fs::write(&object, b"not an object").unwrap();

        let error = elf_comment_strings(&object).unwrap_err();

        let _ = std::fs::remove_dir_all(&root);
        assert_ne!(error.kind(), std::io::ErrorKind::Unsupported);
    }

    #[cfg(target_os = "linux")]
    fn object_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "platform-object-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }
}
