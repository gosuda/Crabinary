use std::io;
use std::path::Path;
use std::process::Command;

use instance::abi::{AbiId, AbiRecords, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::key::Options;
use instance::layout::LayoutTable;
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::fixture::block;
use super::{U32, X86_64_LINUX, abi, checked_options, cpu_for_triple, layout};
use crate::generate;

fn fixture() -> RawInstance {
    let mut signature = abi();
    signature.ret.mode = PassMode::Ignore;
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32],
        arg_count: 0,
        blocks: vec![block(Vec::new(), TerminatorKind::Return)],
    };
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "_RNvC1a1f".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: LayoutTable(vec![layout()]),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: vec!["src/main.rs".to_owned()],
        target: TargetDescriptor {
            triple: X86_64_LINUX.to_owned(),
            cpu: cpu_for_triple(X86_64_LINUX).to_owned(),
            features: Vec::new(),
            pic: false,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab debug sections test")),
        body,
        abis: AbiRecords(vec![signature]),
    }
}

fn has_source_line(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        let mut tokens = line.split_whitespace();
        tokens.next() == Some("src/main.rs") && tokens.next() == Some("7")
    })
}

fn check_decodedline(stdout: &[u8]) -> io::Result<()> {
    let stdout = String::from_utf8_lossy(stdout);
    if !has_source_line(&stdout) {
        return Err(io::Error::other(format!(
            "--debug-dump=decodedline output has no src/main.rs line 7:\n{stdout}"
        )));
    }
    Ok(())
}

fn check_readelf_dumps(path: &Path) -> io::Result<()> {
    for dump in ["--debug-dump=decodedline", "--debug-dump=info"] {
        let output = Command::new("readelf").arg(dump).arg(path).output()?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr)));
        }
        if dump == "--debug-dump=decodedline" {
            check_decodedline(&output.stdout)?;
        }
    }
    Ok(())
}

fn check_debug_sections_are_valid() -> io::Result<()> {
    let raw = fixture();
    let pin = raw.pin;
    let (verified, abis) = instance::verify::verify(raw, &pin).map_err(io::Error::other)?;
    let options = Options {
        debug_lines: true,
        ..checked_options()
    };
    let record = generate(verified, abis, options)
        .map_err(|capability| io::Error::other(format!("generate: {capability:?}")))?;
    for required in [
        ".text",
        ".debug_info",
        ".debug_abbrev",
        ".debug_line",
        ".debug_str",
    ] {
        if !record
            .sections()
            .iter()
            .any(|section| section.name == required)
        {
            return Err(io::Error::other(format!("missing section {required}")));
        }
    }
    let bytes = record.emit().map_err(io::Error::other)?;
    let path = std::env::temp_dir().join(format!("generate-debug-{}.o", std::process::id()));
    std::fs::write(&path, bytes)?;
    let result = check_readelf_dumps(&path);
    std::fs::remove_file(&path)?;
    result
}

#[test]
fn debug_sections_are_valid() -> io::Result<()> {
    check_debug_sections_are_valid()
}
