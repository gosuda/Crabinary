//! Host object-inspection primitives.

use std::io;
use std::path::Path;

/// Producer strings of one object or of each named archive member, in file order.
pub enum ElfComments {
    /// A loose ELF object.
    Object(Vec<String>),
    /// Each archive member, including members without producer strings.
    Archive(Vec<(String, Vec<String>)>),
}

/// The non-empty strings of the `.comment` section of one ELF object.
///
/// # Errors
///
/// Returns the inspection error or `Unsupported` on an unqualified host.
pub fn elf_comment_strings(object: &Path) -> io::Result<Vec<String>> {
    match elf_comments(object)? {
        ElfComments::Object(strings) => Ok(strings),
        ElfComments::Archive(members) => Ok(members
            .into_iter()
            .flat_map(|(_, strings)| strings)
            .collect()),
    }
}

/// Inspects `.comment` without flattening archive members together.
///
/// # Errors
///
/// Returns the host error when the tool cannot run, rejects the object or
/// reports an invalid member header. Other hosts return `Unsupported`.
#[cfg(target_os = "linux")]
pub fn elf_comments(object: &Path) -> io::Result<ElfComments> {
    let output = std::process::Command::new("readelf")
        .env("LC_ALL", "C")
        .args(["-p", ".comment"])
        .arg(object)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(output.status.to_string()));
    }
    let mut members = Vec::new();
    let mut loose = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(header) = line.strip_prefix("File: ") {
            let name = member_name(header, object)?;
            members.push((name.to_owned(), Vec::new()));
        } else if let Some((_, text)) = line.split_once(']')
            && !text.trim().is_empty()
        {
            let strings = members
                .last_mut()
                .map_or(&mut loose, |(_, strings)| strings);
            strings.push(text.trim().to_owned());
        }
    }
    if members.is_empty() {
        Ok(ElfComments::Object(loose))
    } else {
        Ok(ElfComments::Archive(members))
    }
}

#[cfg(target_os = "linux")]
fn member_name<'a>(header: &'a str, archive: &Path) -> io::Result<&'a str> {
    header
        .strip_prefix(archive.to_string_lossy().as_ref())
        .and_then(|rest| rest.strip_prefix('('))
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed archive member header",
            )
        })
}

/// Inspects `.comment` without flattening archive members together.
///
/// # Errors
///
/// Returns `Unsupported` on a host without ELF object inspection.
#[cfg(not(target_os = "linux"))]
pub fn elf_comments(_object: &Path) -> io::Result<ElfComments> {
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
