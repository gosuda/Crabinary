//! Test helper signing synthetic shim unit receipts and output-index records with `$CRABINARY_RECEIPT_KEY_FILE`.

use std::fs;
use std::io;
use std::path::PathBuf;

use receipt::mac::{KEY_LEN, record_mac};

const UNIT_DOMAIN: &str = "crabinary.unit-receipt.v1";
const OUTPUT_DOMAIN: &str = "crabinary.output-index.v1";
const KEY_ID_DOMAIN: &str = "crabinary.receipt-key-id.v1";

struct ShimSignRequest {
    domain: &'static str,
    leaf: &'static str,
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
    let (domain, leaf) = if kind.to_string_lossy() == "unit" {
        (UNIT_DOMAIN, "units")
    } else {
        (OUTPUT_DOMAIN, "outputs")
    };
    Ok(Some(ShimSignRequest {
        domain,
        leaf,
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

fn prepare_shim_dirs(
    receipts_dir: &std::path::Path,
    key_id: &str,
    leaf: &str,
) -> io::Result<(PathBuf, PathBuf)> {
    let auth_dir = receipts_dir.join("auth");
    let tag_dir = auth_dir.join(leaf);
    let ctx_root = auth_dir.join("context");
    let ctx_key = ctx_root.join(key_id);
    let ctx_leaf = ctx_key.join(leaf);
    fs::create_dir_all(&tag_dir)?;
    fs::create_dir_all(&ctx_leaf)?;
    for dir in [&auth_dir, &tag_dir, &ctx_root, &ctx_key, &ctx_leaf] {
        let _ = platform::fs::make_directory_private(dir);
    }
    Ok((tag_dir, ctx_leaf))
}

fn write_shim_mac_tag(req: &ShimSignRequest) -> io::Result<()> {
    let key_bytes = fs::read(&req.key_file)?;
    let key = <[u8; KEY_LEN]>::try_from(key_bytes.as_slice())
        .map_err(|_| io::Error::other("invalid key length"))?;
    let key_id = record_mac(&key, KEY_ID_DOMAIN, "key-id", b"").to_hex()[..32].to_owned();
    let payload = fs::read(&req.target_file)?;
    let (tag_dir, ctx_leaf) = prepare_shim_dirs(&req.receipts_dir, &key_id, req.leaf)?;
    let ctx_record = ctx_leaf.join(&req.record_id);
    fs::write(&ctx_record, &payload)?;
    let tag = record_mac(&key, req.domain, &req.record_id, &payload);
    let mac_path = tag_dir.join(format!("{key_id}_{}.mac", req.record_id));
    fs::write(&mac_path, tag.to_hex())?;
    for file_path in [&req.target_file, &ctx_record, &mac_path] {
        tighten_0600(file_path)?;
    }
    Ok(())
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
