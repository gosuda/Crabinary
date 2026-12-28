//! Windows owner-only protected DACL creation, file tightening, and ACL verification.

#[cfg(any(windows, test))]
use std::io;
#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::sync::OnceLock;
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(windows)]
use super::super::{ChildMode, OpenDirPolicy, invalid_input};
#[cfg(any(windows, test))]
use super::permission_denied;

#[cfg(windows)]
static ACL_STAGE_NONCE: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
const PS_CREATE_PRIVATE_NEW: &str = r#"
$ErrorActionPreference = 'Stop'
$dest = $env:CRAB_ACL_PATH
$stage = $env:CRAB_ACL_STAGE
if (Test-Path -LiteralPath $dest) { exit 17 }
$sid = New-Object System.Security.Principal.SecurityIdentifier($env:CRAB_ACL_USER_SID)
$null = [System.IO.Directory]::CreateDirectory($stage)
try {
  $flags = [System.Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit'
  $prop = [System.Security.AccessControl.PropagationFlags]::None
  $rule = New-Object System.Security.AccessControl.FileSystemAccessRule($sid, 'FullControl', $flags, $prop, 'Allow')
  $stageAcl = New-Object System.Security.AccessControl.DirectorySecurity
  $stageAcl.SetOwner($sid)
  $stageAcl.SetAccessRuleProtection($true, $false)
  $stageAcl.AddAccessRule($rule)
  Set-Acl -LiteralPath $stage -AclObject $stageAcl
  $inner = [System.IO.Path]::Combine($stage, 'inner')
  $null = [System.IO.Directory]::CreateDirectory($inner)
  $innerAcl = New-Object System.Security.AccessControl.DirectorySecurity
  $innerAcl.SetOwner($sid)
  $innerAcl.SetAccessRuleProtection($true, $false)
  $innerAcl.AddAccessRule($rule)
  Set-Acl -LiteralPath $inner -AclObject $innerAcl
  if (Test-Path -LiteralPath $dest) { exit 17 }
  [System.IO.Directory]::Move($inner, $dest)
} finally {
  if (Test-Path -LiteralPath $stage) {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
  }
}
"#;

#[cfg(windows)]
const PS_ENSURE_PRIVATE_DIR: &str = r#"
$ErrorActionPreference = 'Stop'
$p = $env:CRAB_ACL_PATH
$sid = New-Object System.Security.Principal.SecurityIdentifier($env:CRAB_ACL_USER_SID)
if (-not (Test-Path -LiteralPath $p)) {
  $null = [System.IO.Directory]::CreateDirectory($p)
}
$item = Get-Item -LiteralPath $p -Force
if (-not $item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { exit 22 }
$flags = [System.Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit'
$prop = [System.Security.AccessControl.PropagationFlags]::None
$rule = New-Object System.Security.AccessControl.FileSystemAccessRule($sid, 'FullControl', $flags, $prop, 'Allow')
$acl = New-Object System.Security.AccessControl.DirectorySecurity
$acl.SetOwner($sid)
$acl.SetAccessRuleProtection($true, $false)
$acl.AddAccessRule($rule)
Set-Acl -LiteralPath $p -AclObject $acl
"#;

#[cfg(windows)]
const PS_ENSURE_OWNER_WRITABLE_DIR: &str = r#"
$ErrorActionPreference = 'Stop'
$p = $env:CRAB_ACL_PATH
if (-not (Test-Path -LiteralPath $p)) {
  $sid = New-Object System.Security.Principal.SecurityIdentifier($env:CRAB_ACL_USER_SID)
  $null = [System.IO.Directory]::CreateDirectory($p)
  $flags = [System.Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit'
  $prop = [System.Security.AccessControl.PropagationFlags]::None
  $rule = New-Object System.Security.AccessControl.FileSystemAccessRule($sid, 'FullControl', $flags, $prop, 'Allow')
  $acl = New-Object System.Security.AccessControl.DirectorySecurity
  $acl.SetOwner($sid)
  $acl.SetAccessRuleProtection($true, $false)
  $acl.AddAccessRule($rule)
  Set-Acl -LiteralPath $p -AclObject $acl
  exit 0
}
$item = Get-Item -LiteralPath $p -Force
if (-not $item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { exit 22 }
"#;

#[cfg(windows)]
const PS_TIGHTEN_FILE_0600: &str = r#"
$ErrorActionPreference = 'Stop'
$p = $env:CRAB_ACL_PATH
$item = Get-Item -LiteralPath $p -Force
if ($item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { exit 22 }
$sid = New-Object System.Security.Principal.SecurityIdentifier($env:CRAB_ACL_USER_SID)
$rule = New-Object System.Security.AccessControl.FileSystemAccessRule($sid, 'FullControl', 'None', 'None', 'Allow')
$acl = New-Object System.Security.AccessControl.FileSecurity
$acl.SetOwner($sid)
$acl.SetAccessRuleProtection($true, $false)
$acl.AddAccessRule($rule)
Set-Acl -LiteralPath $p -AclObject $acl
"#;

#[cfg(windows)]
const PS_VERIFY_PRIVATE: &str = r#"
$ErrorActionPreference = 'Stop'
$p = $env:CRAB_ACL_PATH
$userSid = $env:CRAB_ACL_USER_SID
$allowed = @($userSid, 'S-1-5-18', 'S-1-5-32-544')
$acl = Get-Acl -LiteralPath $p
$ownerSid = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
if ($allowed -notcontains $ownerSid) { exit 13 }
if (-not $acl.AreAccessRulesProtected) { exit 13 }
foreach ($ace in $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])) {
  if ($ace.AccessControlType -eq 'Allow' -and ($allowed -notcontains $ace.IdentityReference.Value)) {
    exit 13
  }
}
"#;

#[cfg(windows)]
const PS_VERIFY_OWNER_WRITABLE: &str = r#"
$ErrorActionPreference = 'Stop'
$p = $env:CRAB_ACL_PATH
$userSid = $env:CRAB_ACL_USER_SID
$allowed = @($userSid, 'S-1-5-18', 'S-1-5-32-544')
$acl = Get-Acl -LiteralPath $p
$ownerSid = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
if ($allowed -notcontains $ownerSid) { exit 13 }
$writeMask = 0x500D0156
foreach ($ace in $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])) {
  if ($ace.AccessControlType -eq 'Allow' -and ($allowed -notcontains $ace.IdentityReference.Value)) {
    if (([int]$ace.FileSystemRights -band $writeMask) -ne 0) {
      exit 13
    }
  }
}
"#;

#[cfg(windows)]
pub(super) fn create_private_dir_windows(path: &Path, allow_existing: bool) -> io::Result<()> {
    if allow_existing {
        return run_powershell_acl(PS_ENSURE_PRIVATE_DIR, path, None);
    }
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = crate::process::current_process_id();
    let seq = ACL_STAGE_NONCE.fetch_add(1, Ordering::Relaxed);
    let stage = parent.join(format!(".crab-acl-{pid}-{seq}"));
    run_powershell_acl(PS_CREATE_PRIVATE_NEW, path, Some(&stage))
}

#[cfg(windows)]
pub(super) fn ensure_owner_writable_dir_windows(path: &Path) -> io::Result<()> {
    run_powershell_acl(PS_ENSURE_OWNER_WRITABLE_DIR, path, None)
}

#[cfg(windows)]
pub(in crate::fs) fn current_windows_sid_tag() -> Option<String> {
    current_windows_user_sid()
        .ok()
        .map(|sid| format!("sid-{sid}"))
}

#[cfg(windows)]
pub(super) fn apply_child_dir_mode_windows(path: &Path, mode: ChildMode) -> io::Result<()> {
    match mode {
        ChildMode::Private0700 => run_powershell_acl(PS_ENSURE_PRIVATE_DIR, path, None),
        ChildMode::VerifyPrivate0700 => run_powershell_acl(PS_VERIFY_PRIVATE, path, None),
        ChildMode::OwnerWritable => run_powershell_acl(PS_VERIFY_OWNER_WRITABLE, path, None),
        ChildMode::Preserve => Ok(()),
    }
}

#[cfg(windows)]
pub(super) fn verify_dir_policy_windows(path: &Path, policy: OpenDirPolicy) -> io::Result<()> {
    match policy {
        OpenDirPolicy::AnyOwned => Ok(()),
        OpenDirPolicy::OwnerWritable => run_powershell_acl(PS_VERIFY_OWNER_WRITABLE, path, None),
        OpenDirPolicy::Private0700 => run_powershell_acl(PS_VERIFY_PRIVATE, path, None),
    }
}

#[cfg(windows)]
pub(super) fn tighten_file_0600_windows(path: &Path) -> io::Result<()> {
    run_powershell_acl(PS_TIGHTEN_FILE_0600, path, None)
}

#[cfg(windows)]
pub(super) fn verify_file_owner_only_writable_windows(path: &Path) -> io::Result<()> {
    run_powershell_acl(PS_VERIFY_OWNER_WRITABLE, path, None)
}

#[cfg(windows)]
fn run_powershell_acl(script: &str, path: &Path, stage: Option<&Path>) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(invalid_input("ACL target path is empty"));
    }
    let sid = current_windows_user_sid()?;
    let mut cmd = Command::new(system32_executable(
        r"WindowsPowerShell\v1.0\powershell.exe",
    ));
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ])
    .env("CRAB_ACL_PATH", path)
    .env("CRAB_ACL_USER_SID", sid)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    if let Some(stage_dir) = stage {
        cmd.env("CRAB_ACL_STAGE", stage_dir);
    }
    let status = cmd.status()?;
    map_acl_exit_code(status.code())
}

#[cfg(windows)]
fn current_windows_user_sid() -> io::Result<&'static str> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(query_windows_user_sid)
        .as_deref()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows user SID is unavailable",
            )
        })
}

#[cfg(windows)]
fn query_windows_user_sid() -> Option<String> {
    let out = Command::new(system32_executable("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_whoami_csv_sid(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(windows)]
fn system32_executable(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .filter(|val| !val.is_empty())
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join(relative)
}

#[cfg(any(windows, test))]
fn parse_whoami_csv_sid(csv_output: &str) -> Option<String> {
    let line = csv_output.lines().find(|row| !row.trim().is_empty())?;
    let (_, tail) = line.rsplit_once(',')?;
    let candidate = tail.trim().trim_matches('"').trim();
    is_valid_sid_syntax(candidate).then(|| candidate.to_owned())
}

#[cfg(any(windows, test))]
fn is_valid_sid_syntax(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(any(windows, test))]
fn map_acl_exit_code(code: Option<i32>) -> io::Result<()> {
    match code {
        Some(0) => Ok(()),
        Some(17) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "private directory already exists",
        )),
        Some(22) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ACL target is a reparse point or wrong node type",
        )),
        _ => Err(permission_denied(
            "Windows owner-only DACL enforcement or verification failed",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{is_valid_sid_syntax, map_acl_exit_code, parse_whoami_csv_sid};

    fn check_whoami_sid_parser_and_acl_exit_mapping() {
        assert_eq!(
            parse_whoami_csv_sid("\"DESKTOP\\alice\",\"S-1-5-21-111-222-333-1001\"\r\n"),
            Some(String::from("S-1-5-21-111-222-333-1001"))
        );
        assert_eq!(parse_whoami_csv_sid("\"user\",\"not-a-sid\""), None);
        assert!(is_valid_sid_syntax("S-1-5-18"));
        assert!(!is_valid_sid_syntax("S-1-5-18; evil"));
        assert!(map_acl_exit_code(Some(0)).is_ok());
        assert_eq!(
            map_acl_exit_code(Some(17)).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            map_acl_exit_code(Some(22)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            map_acl_exit_code(Some(13)).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn whoami_sid_parser_and_acl_exit_mapping_validate_inputs() {
        check_whoami_sid_parser_and_acl_exit_mapping();
    }
}
