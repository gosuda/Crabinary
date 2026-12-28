//! Protected owner-only Windows DACL enforcement and validation for [`ContainedDirectory`].

#[cfg(test)]
mod tests;

#[cfg(windows)]
use std::io;
#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::sync::OnceLock;

#[cfg(windows)]
use super::super::permission_denied;

#[cfg(any(windows, test))]
const SYSTEM_SID: &str = "S-1-5-18";

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WindowsIdentity {
    pub(super) account_name: String,
    pub(super) user_sid: String,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AceKind {
    Allow,
    Deny,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedAce {
    pub(super) trustee: String,
    pub(super) kind: AceKind,
    pub(super) inherited: bool,
    pub(super) full_control: bool,
    pub(super) grants_write: bool,
}

#[cfg(windows)]
pub(in crate::fs) fn current_windows_user_tag() -> String {
    match cached_windows_identity() {
        Some(id) => sanitize_sid_tag(&id.user_sid),
        None => std::env::var("USERNAME")
            .ok()
            .filter(|v| !v.is_empty())
            .map_or_else(|| String::from("win"), |name| sanitize_sid_tag(&name)),
    }
}

#[cfg(windows)]
fn cached_windows_identity() -> Option<&'static WindowsIdentity> {
    static IDENTITY: OnceLock<Option<WindowsIdentity>> = OnceLock::new();
    IDENTITY.get_or_init(query_windows_identity).as_ref()
}

#[cfg(windows)]
fn query_windows_identity() -> Option<WindowsIdentity> {
    let whoami = system32_tool("whoami.exe");
    let out = Command::new(whoami)
        .args(["/user", "/fo", "csv", "/nh"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_whoami_csv(&text)
}

#[cfg(windows)]
fn system32_tool(exe_name: &str) -> PathBuf {
    if let Some(root) = std::env::var_os("SYSTEMROOT")
        .or_else(|| std::env::var_os("WINDIR"))
        .filter(|val| !val.is_empty())
    {
        let candidate = PathBuf::from(root).join("System32").join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(exe_name)
}

#[cfg(windows)]
pub(super) fn apply_private_windows_dacl(path: &Path) -> io::Result<()> {
    let id = cached_windows_identity().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "effective Windows user SID is unavailable",
        )
    })?;
    let existing = query_icacls_aces(path).unwrap_or_default();
    let icacls = system32_tool("icacls.exe");
    let mut cmd = Command::new(&icacls);
    cmd.arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("*{}:(OI)(CI)F", id.user_sid))
        .arg(format!("*{SYSTEM_SID}:(OI)(CI)F"));
    for trustee in foreign_explicit_trustees(&existing, id) {
        cmd.arg("/remove").arg(&trustee);
    }
    let out = cmd
        .arg("/q")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(permission_denied(
            "failed to apply protected owner-only Windows DACL",
        ));
    }
    verify_windows_private_dacl(path)
}

#[cfg(windows)]
pub(super) fn tighten_owner_only_writable_windows_dacl(path: &Path) -> io::Result<()> {
    if verify_windows_owner_only_writable_dacl(path).is_ok() {
        return Ok(());
    }
    apply_private_windows_dacl(path)
}

#[cfg(windows)]
pub(super) fn verify_windows_private_dacl(path: &Path) -> io::Result<()> {
    let id = cached_windows_identity()
        .ok_or_else(|| permission_denied("effective Windows user SID is unavailable"))?;
    let aces = query_icacls_aces(path)?;
    if !validate_private_aces(&aces, id) {
        return Err(permission_denied(
            "Windows directory DACL is not protected and owner-only",
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn verify_windows_owner_only_writable_dacl(path: &Path) -> io::Result<()> {
    let id = cached_windows_identity()
        .ok_or_else(|| permission_denied("effective Windows user SID is unavailable"))?;
    let aces = query_icacls_aces(path)?;
    if !validate_owner_only_writable_aces(&aces, id) {
        return Err(permission_denied(
            "Windows directory DACL permits non-owner writes",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn query_icacls_aces(path: &Path) -> io::Result<Vec<ParsedAce>> {
    let icacls = system32_tool("icacls.exe");
    let out = Command::new(icacls)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(permission_denied(
            "failed to inspect Windows directory DACL",
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let path_str = path.to_string_lossy();
    parse_icacls_output(&text, &path_str)
        .ok_or_else(|| permission_denied("unrecognized Windows icacls output"))
}

#[cfg(any(windows, test))]
fn sanitize_sid_tag(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(any(windows, test))]
fn parse_whoami_csv(output: &str) -> Option<WindowsIdentity> {
    let line = output.lines().find(|row| !row.trim().is_empty())?.trim();
    let (raw_user, raw_sid) = line.rsplit_once(',')?;
    let account_name = raw_user.trim().trim_matches('"').trim();
    let user_sid = raw_sid.trim().trim_matches('"').trim();
    if account_name.is_empty() || !is_valid_sid(user_sid) {
        return None;
    }
    Some(WindowsIdentity {
        account_name: account_name.to_owned(),
        user_sid: user_sid.to_owned(),
    })
}

#[cfg(any(windows, test))]
fn is_valid_sid(sid: &str) -> bool {
    sid.starts_with("S-1-")
        && sid.len() >= 6
        && !sid.ends_with('-')
        && !sid.contains("--")
        && sid[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

#[cfg(any(windows, test))]
fn parse_icacls_output(output: &str, path_prefix: &str) -> Option<Vec<ParsedAce>> {
    let mut aces = Vec::new();
    for (idx, raw_line) in output.lines().enumerate() {
        let trimmed = raw_line.trim_end_matches('\r');
        if trimmed.trim().is_empty() {
            break;
        }
        let spec = extract_ace_spec_line(trimmed, path_prefix, idx == 0)?;
        if !spec.is_empty() {
            aces.push(parse_single_ace(spec)?);
        }
    }
    (!aces.is_empty()).then_some(aces)
}

#[cfg(any(windows, test))]
fn extract_ace_spec_line<'a>(line: &'a str, path_prefix: &str, is_first: bool) -> Option<&'a str> {
    if !is_first {
        return Some(line.trim());
    }
    let head = line.get(..path_prefix.len())?;
    head.eq_ignore_ascii_case(path_prefix)
        .then(|| line[path_prefix.len()..].trim())
}

#[cfg(any(windows, test))]
fn parse_single_ace(spec: &str) -> Option<ParsedAce> {
    let (trustee_raw, tags) = spec.split_once(":(")?;
    let trustee = trustee_raw.trim();
    if trustee.is_empty() {
        return None;
    }
    let full_tags = format!("({tags}");
    let tokens = collect_paren_tokens(&full_tags);
    if tokens.is_empty() {
        return None;
    }
    let inherited = tokens.contains(&"I");
    let is_deny = tokens.contains(&"DENY") || tokens.contains(&"N");
    let kind = if is_deny {
        AceKind::Deny
    } else {
        AceKind::Allow
    };
    let full_control = !is_deny && tokens.contains(&"F");
    let grants_write = !is_deny && tokens.iter().copied().any(token_grants_write);
    Some(ParsedAce {
        trustee: trustee.to_owned(),
        kind,
        inherited,
        full_control,
        grants_write,
    })
}

#[cfg(any(windows, test))]
fn collect_paren_tokens(tags: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = tags;
    while let Some(start) = rest.find('(') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(')') else {
            break;
        };
        out.push(after[..end].trim());
        rest = &after[end + 1..];
    }
    out
}

#[cfg(any(windows, test))]
fn token_grants_write(token: &str) -> bool {
    token
        .split(',')
        .map(str::trim)
        .any(|part| matches!(part, "F" | "M" | "W" | "D" | "WD" | "AD" | "WDAC" | "WO"))
}

#[cfg(any(windows, test))]
fn foreign_explicit_trustees(aces: &[ParsedAce], id: &WindowsIdentity) -> Vec<String> {
    let mut out = Vec::new();
    for ace in aces {
        if !ace.inherited
            && !is_private_allowed_trustee(&ace.trustee, id)
            && !out
                .iter()
                .any(|seen: &String| seen.eq_ignore_ascii_case(&ace.trustee))
        {
            out.push(ace.trustee.clone());
        }
    }
    out
}

#[cfg(any(windows, test))]
fn is_effective_user_trustee(trustee: &str, id: &WindowsIdentity) -> bool {
    let clean = trustee.strip_prefix('*').unwrap_or(trustee);
    clean.eq_ignore_ascii_case(&id.account_name) || clean.eq_ignore_ascii_case(&id.user_sid)
}

#[cfg(any(windows, test))]
fn is_system_trustee(trustee: &str) -> bool {
    let clean = trustee.strip_prefix('*').unwrap_or(trustee);
    clean.eq_ignore_ascii_case(SYSTEM_SID) || clean.eq_ignore_ascii_case("NT AUTHORITY\\SYSTEM")
}

#[cfg(any(windows, test))]
fn is_administrators_trustee(trustee: &str) -> bool {
    let clean = trustee.strip_prefix('*').unwrap_or(trustee);
    clean.eq_ignore_ascii_case("S-1-5-32-544")
        || clean.eq_ignore_ascii_case("BUILTIN\\Administrators")
}

#[cfg(any(windows, test))]
fn is_private_allowed_trustee(trustee: &str, id: &WindowsIdentity) -> bool {
    is_effective_user_trustee(trustee, id) || is_system_trustee(trustee)
}

#[cfg(any(windows, test))]
fn validate_private_aces(aces: &[ParsedAce], id: &WindowsIdentity) -> bool {
    if aces.is_empty() || aces.iter().any(|ace| ace.inherited) {
        return false;
    }
    let only_allowed = aces
        .iter()
        .all(|ace| ace.kind == AceKind::Deny || is_private_allowed_trustee(&ace.trustee, id));
    let owner_has_full = aces
        .iter()
        .any(|ace| is_effective_user_trustee(&ace.trustee, id) && ace.full_control);
    only_allowed && owner_has_full
}

#[cfg(any(windows, test))]
fn validate_owner_only_writable_aces(aces: &[ParsedAce], id: &WindowsIdentity) -> bool {
    if aces.is_empty() {
        return false;
    }
    let no_foreign_writer = aces.iter().all(|ace| {
        !ace.grants_write
            || is_private_allowed_trustee(&ace.trustee, id)
            || is_administrators_trustee(&ace.trustee)
    });
    let owner_has_full = aces
        .iter()
        .any(|ace| is_effective_user_trustee(&ace.trustee, id) && ace.full_control);
    no_foreign_writer && owner_has_full
}
