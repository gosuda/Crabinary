//! Command receipts and typed failures of the S1 Cargo coordinator (D51).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::Uses;
use receipt::receipt::{Receipt, ReceiptId};
use receipt::snapshot::Saved;

use super::context::Context;

pub(super) fn elapsed_us(start: std::time::Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

fn command_receipt(context: &Context, elapsed: u64) -> Receipt<Saved> {
    let mut timings = BTreeMap::new();
    timings.insert("elapsed_us".to_owned(), elapsed);
    let receipt = Receipt::new(
        ReceiptId::Command {
            request_digest: context.request_digest,
        },
        Vec::new(),
        None,
        Uses::default(),
        context.pin,
        Vec::new(),
        timings,
    );
    if context.wrappers.is_empty() {
        receipt
    } else {
        receipt.with_ignored_wrappers(context.wrappers.clone())
    }
}

fn receipt_line(context: &Context, elapsed: u64) -> Option<String> {
    let receipt = command_receipt(context, elapsed);
    let line = canonical::to_line(&receipt).ok()?;
    String::from_utf8(line).ok()
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("receipt"),
        std::process::id()
    ));
    let result = (|| -> io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(super) fn write_command_receipt(context: &Context, elapsed: u64) -> Result<(), PathBuf> {
    let path = context
        .receipts
        .join(format!("{}.json", context.request_digest.digest().to_hex()));
    let receipt = command_receipt(context, elapsed);
    let bytes = canonical::to_vec(&receipt).map_err(|_| path.clone())?;
    write_file(&path, &bytes).map_err(|_| path)
}

fn store_write_line(path: &Path) -> String {
    format!(
        "crab: StoreWriteFailed: store write failed at {}: check free space and write access",
        path.display()
    )
}

pub(super) fn store_write_failure(context: &Context, elapsed: u64, path: &Path) -> u8 {
    eprintln!("{}", store_write_line(path));
    if let Some(line) = receipt_line(context, elapsed) {
        eprint!("{line}");
    }
    101
}

pub(super) fn typed_failure(context: &Context, elapsed: u64, diagnostic: &str) -> u8 {
    if let Err(path) = write_command_receipt(context, elapsed) {
        return store_write_failure(context, elapsed, &path);
    }
    eprintln!("{diagnostic}");
    if let Some(line) = receipt_line(context, elapsed) {
        eprint!("{line}");
    }
    101
}

pub(super) fn invalid_stream(context: &Context, elapsed: u64) -> u8 {
    typed_failure(
        context,
        elapsed,
        "crab: EffectFailed: invalid Cargo message stream: check the Cargo process output",
    )
}

pub(super) fn effect_failure(context: &Context, elapsed: u64) -> u8 {
    typed_failure(
        context,
        elapsed,
        "crab: EffectFailed: effect failed: check the effect receipt",
    )
}
