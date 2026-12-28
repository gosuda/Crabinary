//! Test helper signing synthetic shim unit receipts and output-index records with `$CRABINARY_RECEIPT_KEY_FILE`.

use std::fs;
use std::io;
use std::path::PathBuf;

use receipt::mac::{KEY_LEN, record_mac};

const UNIT_DOMAIN: &str = "crabinary.unit-receipt.v1";
const OUTPUT_DOMAIN: &str = "crabinary.output-index.v1";

struct ShimSignRequest {
    domain: &'static str,
    subdir: &'static str,
    record_id: String,
    target_file: PathBuf,
    key_file: PathBuf,
    receipts_dir: PathBuf,
}

fn required_env_path(name: &str) -> io::Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("missing required shim environment variable"))
}

fn read_shim_request() -> io::Result<Option<ShimSignRequest>> {
    let Some(kind) = std::env::var_os("SHIM_SIGN_KIND") else {
        return Ok(None);
    };
    let (domain, subdir) = if kind.to_string_lossy() == "unit" {
        (UNIT_DOMAIN, "auth/units")
    } else {
        (OUTPUT_DOMAIN, "auth/outputs")
    };
    Ok(Some(ShimSignRequest {
        domain,
        subdir,
        record_id: std::env::var("SHIM_SIGN_ID").map_err(io::Error::other)?,
        target_file: required_env_path("SHIM_SIGN_FILE")?,
        key_file: required_env_path("CRABINARY_RECEIPT_KEY_FILE")?,
        receipts_dir: required_env_path("CRABINARY_RECEIPTS")?,
    }))
}

pub(crate) fn maybe_run_shim_signer() -> io::Result<bool> {
    let Some(req) = read_shim_request()? else {
        return Ok(false);
    };
    write_shim_mac_tag(&req)?;
    Ok(true)
}

fn write_shim_mac_tag(req: &ShimSignRequest) -> io::Result<()> {
    let key_bytes = fs::read(&req.key_file)?;
    let key = <[u8; KEY_LEN]>::try_from(key_bytes.as_slice())
        .map_err(|_| io::Error::other("invalid key length"))?;
    let payload = fs::read(&req.target_file)?;
    let tag_dir = req.receipts_dir.join(req.subdir);
    fs::create_dir_all(&tag_dir)?;
    let _ = platform::fs::make_directory_private(&req.receipts_dir.join("auth"));
    let _ = platform::fs::make_directory_private(&tag_dir);
    let tag = record_mac(&key, req.domain, &req.record_id, &payload);
    let mac_path = tag_dir.join(format!("{}.mac", req.record_id));
    fs::write(&mac_path, tag.to_hex())?;
    tighten_0600(&req.target_file)?;
    tighten_0600(&mac_path)
}

#[cfg(unix)]
fn tighten_0600(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn tighten_0600(path: &std::path::Path) -> io::Result<()> {
    fs::metadata(path).map(|_| ())
}
