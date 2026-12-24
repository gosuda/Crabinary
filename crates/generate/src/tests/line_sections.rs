//! One compile unit spans every code section of an object (D19).

use std::io;
use std::process::Command;

use instance::abi::AbiRecords;
use instance::key::{OptLevel, Options};
use instance::record::InstanceBody;

use super::fixture::Fixture;
use super::programs;
use crate::CodeRecord;

fn options() -> Options {
    Options {
        debug_lines: true,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: false,
    }
}

fn verified(fixture: Fixture) -> io::Result<(InstanceBody, AbiRecords)> {
    let symbol = fixture.symbol;
    let (raw, pin) = fixture.raw();
    instance::verify::verify(raw, &pin)
        .map_err(|error| io::Error::other(format!("verify {symbol}: {error:?}")))
}

fn section_names(record: &CodeRecord) -> Vec<&str> {
    record
        .sections()
        .iter()
        .map(|section| section.name.as_str())
        .collect()
}

fn info_dump(record: &CodeRecord, suffix: &str) -> io::Result<String> {
    let bytes = record
        .emit()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let path = std::env::temp_dir().join(format!(
        "generate-line-sections-{suffix}-{}.o",
        std::process::id()
    ));
    std::fs::write(&path, &bytes)?;
    let output = Command::new("readelf")
        .args(["--debug-dump=info"])
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(&path);
    let output = output?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn two_functions() -> io::Result<CodeRecord> {
    let items = vec![verified(programs::swaps())?, verified(programs::triples())?];
    crate::lower::generate_many(items, options())
        .map_err(|capability| io::Error::other(format!("generate_many: {capability:?}")))
}

fn one_function() -> io::Result<CodeRecord> {
    let (body, abis) = verified(programs::swaps())?;
    crate::generate(body, abis, options())
        .map_err(|capability| io::Error::other(format!("generate: {capability:?}")))
}

fn check_two_functions_use_one_cu_with_ranges() -> io::Result<()> {
    let record = two_functions()?;
    let names = section_names(&record);
    if names.iter().filter(|name| **name == ".text").count() != 2 {
        return Err(io::Error::other(format!("text sections: {names:?}")));
    }
    if !names.contains(&".debug_ranges") {
        return Err(io::Error::other(format!(
            "missing .debug_ranges: {names:?}"
        )));
    }
    let dump = info_dump(&record, "two")?;
    if dump.matches("Compilation Unit @").count() != 1 {
        return Err(io::Error::other(format!(
            "expected one compile unit:\n{dump}"
        )));
    }
    if !dump.contains("DW_AT_ranges") {
        return Err(io::Error::other(format!("no DW_AT_ranges:\n{dump}")));
    }
    if dump.contains("DW_AT_low_pc") || dump.contains("DW_AT_high_pc") {
        return Err(io::Error::other(format!(
            "low/high pair present with ranges:\n{dump}"
        )));
    }
    Ok(())
}

#[test]
fn two_functions_use_one_cu_with_ranges() -> io::Result<()> {
    check_two_functions_use_one_cu_with_ranges()
}

fn check_one_function_has_no_ranges() -> io::Result<()> {
    let record = one_function()?;
    if section_names(&record).contains(&".debug_ranges") {
        return Err(io::Error::other("unexpected .debug_ranges"));
    }
    Ok(())
}

#[test]
fn one_function_has_no_ranges() -> io::Result<()> {
    check_one_function_has_no_ranges()
}
