mod compile_fail;
mod exec;
mod fixture;
mod line_sections;
mod programs;
mod variadic;

use std::io;
use std::process::Command;

use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::key::{OptLevel, Options};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{Block, SourceLoc};
use instance::record::RawInstance;
use instance::terminator::{Terminator, TerminatorKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::generate;

const LOC: SourceLoc = SourceLoc {
    file: 0,
    line: 7,
    column: 3,
};

fn layout() -> Layout {
    Layout {
        size: 4,
        align: 4,
        repr: Repr::Scalar(Scalar::Int {
            bits: 32,
            signed: false,
        }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn fixture() -> (RawInstance, Pin) {
    let pin = Pin::new(Digest::of(b"rustc 1.100.1"));
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: ArgAbi {
            layout: LayoutId(0),
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let code = Code {
        abi: AbiId(0),
        locals: vec![LayoutId(0)],
        arg_count: 0,
        blocks: vec![Block {
            statements: Vec::new(),
            terminator: Terminator {
                loc: LOC,
                kind: TerminatorKind::Return,
            },
            cleanup: false,
        }],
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
        files: vec!["src/main.rs".to_owned()],
        target: TargetDescriptor {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: "x86-64".to_owned(),
            features: Vec::new(),
            pic: false,
        },
    };
    (
        RawInstance {
            pin,
            body,
            abis: AbiRecords(vec![abi]),
        },
        pin,
    )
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

fn check_readelf_dumps(path: &std::path::Path) -> io::Result<()> {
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
    let (raw, pin) = fixture();
    let (verified, abis) = instance::verify::verify(raw, &pin)
        .map_err(|error| io::Error::other(format!("verify: {error:?}")))?;
    let options = Options {
        debug_lines: true,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: false,
    };
    let record = generate(verified, abis, options)
        .map_err(|capability| io::Error::other(format!("generate: {capability:?}")))?;
    let names: Vec<&str> = record
        .sections()
        .iter()
        .map(|section| section.name.as_str())
        .collect();
    for required in [
        ".text",
        ".debug_info",
        ".debug_abbrev",
        ".debug_line",
        ".debug_str",
    ] {
        if !names.contains(&required) {
            return Err(io::Error::other(format!("missing section {required}")));
        }
    }
    let bytes = record
        .emit()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let path = std::env::temp_dir().join(format!("generate-debug-{}.o", std::process::id()));
    std::fs::write(&path, &bytes)?;
    check_readelf_dumps(&path)?;
    let _ = std::fs::remove_file(&path);
    Ok(())
}

#[test]
fn debug_sections_are_valid() -> io::Result<()> {
    check_debug_sections_are_valid()
}
