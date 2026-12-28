//! Windows reparse-point checks and protected owner-only DACL enforcement for [`super::ContainedDirectory`].

#[cfg(not(unix))]
use std::fs::File;
use std::fs::Metadata;
#[cfg(windows)]
use std::fs::OpenOptions;
#[cfg(any(not(unix), test))]
use std::io;
#[cfg(not(unix))]
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::process::{Command, Stdio};

#[cfg(not(unix))]
use super::invalid_input;
#[cfg(any(windows, test))]
use super::permission_denied;

#[cfg(any(windows, test))]
const BUILTIN_ADMINS_SID: &str = "S-1-5-32-544";
#[cfg(any(windows, test))]
const FULL_CONTROL_MASK: i64 = 0x001F_01FF;
#[cfg(any(windows, test))]
const CONTAINER_AND_OBJECT_INHERIT: i64 = 3;

#[cfg(windows)]
const TIGHTEN_DACL_SCRIPT: &str = "\
$ErrorActionPreference = 'Stop'; \
$p = $env:CRAB_ACL_TARGET; \
$attr = [System.IO.File]::GetAttributes($p); \
if (($attr -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { exit 11 }; \
if (($attr -band [System.IO.FileAttributes]::Directory) -eq 0) { exit 12 }; \
$id = [System.Security.Principal.WindowsIdentity]::GetCurrent(); \
$cur = [System.IO.Directory]::GetAccessControl($p); \
$curOwner = $cur.GetOwner([System.Security.Principal.SecurityIdentifier]); \
if (($curOwner -ne $id.User) -and ($curOwner -ne $id.Owner)) { exit 13 }; \
$sec = New-Object System.Security.AccessControl.DirectorySecurity; \
$sec.SetAccessRuleProtection($true, $false); \
$rule = New-Object System.Security.AccessControl.FileSystemAccessRule(\
  $id.User, \
  [System.Security.AccessControl.FileSystemRights]::FullControl, \
  ([System.Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit'), \
  [System.Security.AccessControl.PropagationFlags]::None, \
  [System.Security.AccessControl.AccessControlType]::Allow\
); \
$sec.AddAccessRule($rule); \
[System.IO.Directory]::SetAccessControl($p, $sec)";

#[cfg(windows)]
const VERIFY_DACL_SCRIPT: &str = "\
$ErrorActionPreference = 'Stop'; \
$p = $env:CRAB_ACL_TARGET; \
$attr = [System.IO.File]::GetAttributes($p); \
if (($attr -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { exit 11 }; \
if (($attr -band [System.IO.FileAttributes]::Directory) -eq 0) { exit 12 }; \
$id = [System.Security.Principal.WindowsIdentity]::GetCurrent(); \
$sec = [System.IO.Directory]::GetAccessControl($p); \
$owner = $sec.GetOwner([System.Security.Principal.SecurityIdentifier]).Value; \
$prot = if ($sec.AreAccessRulesProtected) { '1' } else { '0' }; \
Write-Output (\"META`t\" + $id.User.Value + \"`t\" + $id.Owner.Value + \"`t\" + $owner + \"`t\" + $prot); \
foreach ($r in $sec.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])) { \
  $sid = $r.IdentityReference.Value; \
  $kind = $r.AccessControlType.ToString(); \
  $rights = [int]$r.FileSystemRights; \
  $inh = [int]$r.InheritanceFlags; \
  $prop = [int]$r.PropagationFlags; \
  Write-Output (\"ACE`t\" + $sid + \"`t\" + $kind + \"`t\" + $rights + \"`t\" + $inh + \"`t\" + $prop); \
}";

#[cfg(windows)]
pub(in crate::fs::nofollow) fn is_link_or_reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
pub(in crate::fs::nofollow) fn is_link_or_reparse(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

#[cfg(windows)]
pub(super) fn open_dir_nofollow_non_unix(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_SHARE_READ_WRITE: u32 = 1 | 2;
    const DIR_REPARSE_FLAGS: u32 = 0x0200_0000 | 0x0020_0000;
    let link_meta = std::fs::symlink_metadata(path)?;
    if is_link_or_reparse(&link_meta) || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(DIR_REPARSE_FLAGS)
        .open(path)?;
    verify_open_handle_is_plain_dir(&file)?;
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn open_dir_nofollow_non_unix(path: &Path) -> io::Result<File> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    File::open(path)
}

#[cfg(windows)]
pub(super) fn tighten_created_non_unix_dir(path: &Path, require_empty: bool) -> io::Result<()> {
    let file = open_dir_nofollow_non_unix(path)?;
    tighten_windows_dir_dacl(path)?;
    verify_windows_dir_dacl(path, true)?;
    verify_open_handle_is_plain_dir(&file)?;
    if require_empty && std::fs::read_dir(path)?.next().is_some() {
        return Err(permission_denied(
            "newly created private directory contained unexpected entries",
        ));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(super) fn tighten_created_non_unix_dir(path: &Path, require_empty: bool) -> io::Result<()> {
    let _ = require_empty;
    std::fs::metadata(path).map(|_| ())
}

#[cfg(windows)]
pub(super) fn verify_reopened_non_unix_dir(
    path: &Path,
    file: &File,
    require_private: bool,
) -> io::Result<()> {
    if require_private {
        verify_windows_dir_dacl(path, true)?;
    }
    verify_open_handle_is_plain_dir(file)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn verify_reopened_non_unix_dir(
    path: &Path,
    file: &File,
    require_private: bool,
) -> io::Result<()> {
    let _ = (path, file, require_private);
    Ok(())
}

#[cfg(windows)]
pub(super) fn verify_or_tighten_non_unix_child(
    path: &Path,
    file: &File,
    tighten_private: bool,
) -> io::Result<()> {
    if tighten_private {
        tighten_windows_dir_dacl(path)?;
    }
    verify_windows_dir_dacl(path, tighten_private)?;
    verify_open_handle_is_plain_dir(file)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn verify_or_tighten_non_unix_child(
    path: &Path,
    file: &File,
    tighten_private: bool,
) -> io::Result<()> {
    let _ = (path, file, tighten_private);
    Ok(())
}

#[cfg(windows)]
fn verify_open_handle_is_plain_dir(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    if is_link_or_reparse(&meta) || !meta.is_dir() {
        return Err(invalid_input(
            "opened handle is a reparse point or non-directory",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn tighten_windows_dir_dacl(path: &Path) -> io::Result<()> {
    let out = run_powershell_acl_script(path, TIGHTEN_DACL_SCRIPT)?;
    if !out.status.success() {
        return Err(permission_denied(
            "failed to apply protected owner-only Windows directory DACL",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn verify_windows_dir_dacl(path: &Path, require_private: bool) -> io::Result<()> {
    let out = run_powershell_acl_script(path, VERIFY_DACL_SCRIPT)?;
    if !out.status.success() {
        return Err(permission_denied(
            "failed to inspect Windows directory security descriptor",
        ));
    }
    let text = String::from_utf8(out.stdout)
        .map_err(|_| permission_denied("invalid UTF-8 in Windows ACL report"))?;
    validate_acl_report(&text, require_private)
}

#[cfg(windows)]
fn run_powershell_acl_script(path: &Path, script: &str) -> io::Result<std::process::Output> {
    Command::new(system_powershell_path())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .env("CRAB_ACL_TARGET", path)
        .stdin(Stdio::null())
        .output()
}

#[cfg(windows)]
fn system_powershell_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
}

#[cfg(any(windows, test))]
fn validate_acl_report(report: &str, require_private: bool) -> io::Result<()> {
    let mut lines = report.lines().map(str::trim).filter(|l| !l.is_empty());
    let meta_line = lines
        .next()
        .ok_or_else(|| permission_denied("empty Windows ACL report"))?;
    let (user_sid, token_owner_sid, is_protected) = parse_meta_line(meta_line)?;
    if !require_private {
        return Ok(());
    }
    if !is_protected {
        return Err(permission_denied(
            "directory DACL is not protected from inheritance",
        ));
    }
    verify_ace_lines(lines, user_sid, token_owner_sid)
}

#[cfg(any(windows, test))]
fn parse_meta_line(line: &str) -> io::Result<(&str, &str, bool)> {
    let parts: Vec<&str> = line.split('\t').collect();
    let ["META", user_sid, token_owner_sid, dir_owner_sid, prot] = parts.as_slice() else {
        return Err(permission_denied("malformed Windows ACL metadata line"));
    };
    if !is_valid_sid(user_sid) || !is_valid_sid(token_owner_sid) || !is_valid_sid(dir_owner_sid) {
        return Err(permission_denied("invalid SID in Windows ACL metadata"));
    }
    if !is_allowed_trustee(dir_owner_sid, user_sid, token_owner_sid) {
        return Err(permission_denied(
            "directory owner differs from the current user",
        ));
    }
    Ok((user_sid, token_owner_sid, *prot == "1"))
}

#[cfg(any(windows, test))]
fn verify_ace_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    user_sid: &str,
    token_owner_sid: &str,
) -> io::Result<()> {
    let mut has_owner_full_control = false;
    for line in lines {
        if check_single_ace_line(line, user_sid, token_owner_sid)? {
            has_owner_full_control = true;
        }
    }
    if !has_owner_full_control {
        return Err(permission_denied(
            "directory DACL lacks inherited full control for the current user",
        ));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn check_single_ace_line(line: &str, user_sid: &str, token_owner_sid: &str) -> io::Result<bool> {
    let parts: Vec<&str> = line.split('\t').collect();
    let ["ACE", sid, kind, rights_raw, inh_raw, prop_raw] = parts.as_slice() else {
        return Err(permission_denied("malformed Windows ACE line"));
    };
    if !is_valid_sid(sid) || !is_allowed_trustee(sid, user_sid, token_owner_sid) {
        return Err(permission_denied(
            "directory DACL grants access to another principal",
        ));
    }
    if *kind != "Allow" {
        return Err(permission_denied("directory DACL contains a non-allow ACE"));
    }
    let rights = rights_raw.parse::<i64>().unwrap_or(0);
    let inh = inh_raw.parse::<i64>().unwrap_or(0);
    let prop = prop_raw.parse::<i64>().unwrap_or(-1);
    let full = *sid == user_sid
        && (rights & FULL_CONTROL_MASK) == FULL_CONTROL_MASK
        && (inh & CONTAINER_AND_OBJECT_INHERIT) == CONTAINER_AND_OBJECT_INHERIT
        && prop == 0;
    Ok(full)
}

#[cfg(any(windows, test))]
fn is_allowed_trustee(candidate: &str, user_sid: &str, token_owner_sid: &str) -> bool {
    candidate == user_sid || (token_owner_sid == BUILTIN_ADMINS_SID && candidate == token_owner_sid)
}

#[cfg(any(windows, test))]
fn is_valid_sid(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-") else {
        return false;
    };
    let mut count = 0_usize;
    for part in rest.split('-') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 3
}

#[cfg(test)]
mod tests {
    use super::validate_acl_report;

    fn check_windows_acl_validator_enforces_protected_owner_only_dacl() {
        let valid = "META\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\t1\n\
                     ACE\tS-1-5-21-10-20-30-1001\tAllow\t2032127\t3\t0\n";
        assert!(validate_acl_report(valid, true).is_ok());

        let unprotected = "META\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\t0\n\
             ACE\tS-1-5-21-10-20-30-1001\tAllow\t2032127\t3\t0\n";
        assert!(validate_acl_report(unprotected, true).is_err());
        assert!(validate_acl_report(unprotected, false).is_ok());

        let foreign_owner = "META\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1002\t1\n\
             ACE\tS-1-5-21-10-20-30-1001\tAllow\t2032127\t3\t0\n";
        assert!(validate_acl_report(foreign_owner, true).is_err());
        assert!(validate_acl_report(foreign_owner, false).is_err());

        let shared_users_ace = "META\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\tS-1-5-21-10-20-30-1001\t1\n\
             ACE\tS-1-5-21-10-20-30-1001\tAllow\t2032127\t3\t0\n\
             ACE\tS-1-5-32-545\tAllow\t2032127\t3\t0\n";
        assert!(validate_acl_report(shared_users_ace, true).is_err());

        let admin_token_owner = "META\tS-1-5-21-10-20-30-500\tS-1-5-32-544\tS-1-5-32-544\t1\n\
             ACE\tS-1-5-21-10-20-30-500\tAllow\t2032127\t3\t0\n";
        assert!(validate_acl_report(admin_token_owner, true).is_ok());
    }

    #[test]
    fn windows_acl_validator_enforces_protected_owner_only_dacl() {
        check_windows_acl_validator_enforces_protected_owner_only_dacl();
    }
}
