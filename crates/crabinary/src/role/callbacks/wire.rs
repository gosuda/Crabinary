//! Decoders for the adapter's callback requests (D24, D51).

use instance::key::{OptLevel, Options};
use receipt::capability::Capability;
use std::path::Path;

pub(super) struct GenerateRequest<'a> {
    pub(super) options: Options,
    pub(super) required: Vec<Capability>,
    pub(super) raw: &'a [u8],
}

fn take_u32(bytes: &[u8], at: &mut usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let value = u32::from_le_bytes(bytes.get(*at..end)?.try_into().ok()?);
    *at = end;
    Some(value)
}

fn take_bytes<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(take_u32(bytes, at)?).ok()?;
    let end = (*at).checked_add(len)?;
    let slice = bytes.get(*at..end)?;
    *at = end;
    Some(slice)
}

fn take_text<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a str> {
    std::str::from_utf8(take_bytes(bytes, at)?).ok()
}

fn parse_sources(bytes: &[u8], at: &mut usize, count: usize) -> Option<Vec<String>> {
    let mut sources = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        sources.push(take_text(bytes, at)?.to_owned());
    }
    Some(sources)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Report {
    Required,
    Refused,
}

pub(super) fn parse_miss(bytes: &[u8]) -> Option<(Report, Capability, Vec<String>)> {
    let (tag, bytes) = bytes.split_first()?;
    let kind = match tag {
        b'?' => Report::Required,
        b'!' => Report::Refused,
        _ => return None,
    };
    let mut at = 0;
    let capability = take_text(bytes, &mut at)?.parse::<Capability>().ok()?;
    let count = usize::try_from(take_u32(bytes, &mut at)?).ok()?;
    let sources = parse_sources(bytes, &mut at, count)?;
    (at == bytes.len()).then_some((kind, capability, sources))
}

fn parse_options(bytes: &[u8]) -> Option<Options> {
    if bytes.len() < 4 {
        return None;
    }
    let opt_level = match bytes[0] {
        0 => OptLevel::None,
        1 => OptLevel::Speed,
        _ => return None,
    };
    Some(Options {
        opt_level,
        debug_lines: bytes[1] != 0,
        enable_verifier: bytes[2] != 0,
        regalloc_checker: bytes[3] != 0,
    })
}

fn parse_capabilities(bytes: &[u8], at: &mut usize, count: usize) -> Option<Vec<Capability>> {
    let mut required = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        required.push(take_text(bytes, at)?.parse::<Capability>().ok()?);
    }
    Some(required)
}

pub(super) fn parse_generate(bytes: &[u8]) -> Option<GenerateRequest<'_>> {
    let options = parse_options(bytes)?;
    let mut at = 4;
    let count = usize::try_from(take_u32(bytes, &mut at)?).ok()?;
    let required = parse_capabilities(bytes, &mut at, count)?;
    Some(GenerateRequest {
        options,
        required,
        raw: bytes.get(at..)?,
    })
}

fn has_extension(name: &str, extension: &str) -> bool {
    let suffix_len = extension.len() + 1;
    name.get(name.len().saturating_sub(suffix_len)..)
        .and_then(|suffix| suffix.strip_prefix('.'))
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(extension))
}

fn secret_suffix(name: &str) -> bool {
    name.starts_with(".env.")
        || ["jks", "kdbx", "key", "keystore", "p12", "pem", "pfx", "ppk"]
            .iter()
            .any(|extension| has_extension(name, extension))
}

fn secret_name(name: &str) -> bool {
    if matches!(
        name,
        ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
    ) {
        return false;
    }
    matches!(
        name,
        ".aws"
            | ".credentials"
            | ".dockercfg"
            | ".env"
            | ".envrc"
            | ".git-credentials"
            | ".gnupg"
            | ".htpasswd"
            | ".netrc"
            | "_netrc"
            | ".npmrc"
            | ".passwd"
            | ".pypirc"
            | ".ssh"
            | "access_token"
            | "auth.json"
            | "client_secret.json"
            | "credentials"
            | "credentials.json"
            | "credentials.toml"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | "id_ed448"
            | "id_elliptic_curve"
            | "id_rsa"
            | "keystore"
            | "krb5.keytab"
            | "passwd"
            | "password"
            | "passwords"
            | "secret"
            | "secret.json"
            | "secret.key"
            | "secret.toml"
            | "secret.txt"
            | "secret.yaml"
            | "secret.yml"
            | "secrets"
            | "secrets.json"
            | "secrets.toml"
            | "secrets.txt"
            | "secrets.yaml"
            | "secrets.yml"
            | "service-account.json"
            | "service_account.json"
            | "serviceaccount.json"
            | "shadow"
            | "token"
            | "token.json"
    ) || secret_suffix(name)
}

pub(super) fn is_secret_path(path: &Path) -> bool {
    if path
        .components()
        .any(|component| component.as_os_str() == ".git")
    {
        return true;
    }
    let mut current = path.to_path_buf();
    let mut reached_non_link = false;
    for _ in 0..8 {
        let Ok(target) = std::fs::read_link(&current) else {
            reached_non_link = true;
            break;
        };
        let resolved = if target.is_absolute() {
            target
        } else {
            match current.parent() {
                Some(parent) => parent.join(target),
                None => target,
            }
        };
        if resolved
            .components()
            .any(|component| component.as_os_str() == ".git")
        {
            return true;
        }
        if resolved
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(secret_name)
        {
            return true;
        }
        current = resolved;
    }
    if !reached_non_link {
        return true;
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(secret_name)
}
