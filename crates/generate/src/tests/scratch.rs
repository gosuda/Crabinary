//! Compare owned records and emitted objects before interpreting paired timings.

use std::io::Write;
use std::time::Instant;

use instance::abi::AbiRecords;
use instance::body::BodyKind;
use instance::key::{OptLevel, Options};
use instance::mir::BlockId;
use instance::record::{InstanceBody, RawInstance};
use instance::terminator::TerminatorKind;
use instance::verify::verify;

use super::debug_lines::multiline_raw;
use super::{AARCH64_LINUX, X86_64_LINUX, object_bytes, options, raw, static_raw};
use crate::lower::Reuse::{Both, Fresh, Frontend};
use crate::lower::{Attempt, Reuse};
use crate::{CodeRecord, Generator, SectionKind, generate};

type Input = (InstanceBody, AbiRecords);

fn verified(input: RawInstance) -> Input {
    let pin = input.pin;
    verify(input, &pin).expect("the workload verifies")
}

fn chain(calls: u32) -> RawInstance {
    let mut input = raw(X86_64_LINUX, true);
    let BodyKind::Function(code) = &mut input.body.kind else {
        panic!("expected a function");
    };
    let call = code.blocks[0].clone();
    let ret = code.blocks.pop().expect("return");
    code.blocks.clear();
    for next in 1..=calls {
        let mut block = call.clone();
        let TerminatorKind::Call { target, .. } = &mut block.terminator.kind else {
            panic!("expected a direct call");
        };
        *target = Some(BlockId(next));
        code.blocks.push(block);
    }
    code.blocks.push(ret);
    input
}

fn compare(attempt: &mut Attempt, input: RawInstance, opts: Options) -> CodeRecord {
    let (body, abis) = verified(input);
    let fresh = generate(body.clone(), abis.clone(), opts).expect("fresh compilation");
    let actual = attempt
        .run(body.body(), abis, opts)
        .expect("trial compilation");
    assert_eq!(actual, fresh);
    assert_eq!(object_bytes(&actual), object_bytes(&fresh));
    actual
}

fn has_section(record: &CodeRecord, kind: SectionKind) -> bool {
    record.sections().iter().any(|s| s.kind == kind)
}

fn check_mixed_inputs() {
    let debug = Options {
        debug_lines: true,
        ..options()
    };
    let speed = Options {
        opt_level: OptLevel::Speed,
        ..options()
    };
    for mode in [Fresh, Frontend, Both] {
        let mut attempt = Attempt::new(mode);
        let large = compare(&mut attempt, chain(64), options());
        assert!(large.relocations().len() >= 64);
        assert_eq!(attempt.retained(), (mode != Fresh, mode == Both));
        let small = multiline_raw(AARCH64_LINUX, "mixed", 42);
        let lines = compare(&mut attempt, small, debug);
        assert!(has_section(&lines, SectionKind::Debug));
        let mut tuned = raw(X86_64_LINUX, true);
        tuned.body.target.cpu = "x86-64-v3".to_owned();
        compare(&mut attempt, tuned, speed);
        compare(&mut attempt, static_raw(AARCH64_LINUX), options());
        compare(&mut attempt, raw("x86_64-pc-windows-msvc", true), options());
        compare(&mut attempt, raw("aarch64-apple-darwin", true), speed);
        let mut unwind = raw(X86_64_LINUX, true);
        unwind.abis.0[0].can_unwind = true;
        let frame = compare(&mut attempt, unwind, debug);
        assert!(has_section(&frame, SectionKind::Unwind));
        compare(&mut attempt, raw(AARCH64_LINUX, false), speed);
        let again = compare(&mut attempt, raw(X86_64_LINUX, true), options());
        assert_eq!(again.sections()[0].kind, SectionKind::Text);
        assert!(!has_section(&again, SectionKind::Debug));
        assert!(!has_section(&again, SectionKind::Unwind));
    }
}

fn check_block_capacity() {
    let mut attempt = Attempt::new(Both);
    let small = raw(X86_64_LINUX, true);
    compare(&mut attempt, small.clone(), options());
    let before = attempt.block_capacity();
    compare(&mut attempt, chain(64), options());
    let large = attempt.block_capacity();
    for _ in 0..15 {
        compare(&mut attempt, small.clone(), options());
    }
    let after = attempt.block_capacity();
    assert!(before > 0);
    assert!(large >= 64);
    assert!(after > 0);
    let mut invalid = small;
    invalid.body.symbols[0].weak = true;
    let (body, abis) = verified(invalid);
    assert!(attempt.run(body.body(), abis, options()).is_err());
    assert_eq!(attempt.block_capacity(), 0);
    writeln!(
        std::io::stdout().lock(),
        "scratch-layout-slots small={before} large={large} after-15={after} refused=0"
    )
    .expect("write layout capacity");
}

fn check_refusals() {
    let mut early = raw(X86_64_LINUX, true);
    early.body.symbols[0].weak = true;
    let mut late = multiline_raw(X86_64_LINUX, "bad_path", 10);
    late.body.files[0] = "bad\0path.rs".to_owned();
    let debug = Options {
        debug_lines: true,
        ..options()
    };
    for mode in [Frontend, Both] {
        let mut attempt = Attempt::new(mode);
        let first = compare(&mut attempt, raw(X86_64_LINUX, true), options());
        for invalid in [early.clone(), late.clone()] {
            let (body, abis) = verified(invalid);
            let error = generate(body.clone(), abis.clone(), debug).expect_err("refusal");
            assert_eq!(attempt.run(body.body(), abis, debug), Err(error));
            assert_eq!(attempt.retained(), (false, false));
            let next = compare(&mut attempt, raw(X86_64_LINUX, true), options());
            assert_eq!(next, first);
        }
    }
}

fn sample(inputs: &[Input], expected: &[CodeRecord], mode: Reuse, opts: Options) -> u128 {
    let tables: Vec<_> = inputs.iter().map(|(_, abis)| abis.clone()).collect();
    let mut records = Vec::with_capacity(inputs.len());
    let start = Instant::now();
    let mut attempt = Attempt::new(mode);
    for ((body, _), abis) in inputs.iter().zip(tables) {
        records.push(attempt.run(body.body(), abis, opts).expect("trial record"));
    }
    drop(attempt);
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(records, expected);
    for (actual, fresh) in records.iter().zip(expected) {
        assert_eq!(object_bytes(actual), object_bytes(fresh));
    }
    elapsed
}

fn measure(label: &str, inputs: &[Input], opts: Options) {
    let expected: Vec<_> = inputs
        .iter()
        .map(|(body, abis)| generate(body.clone(), abis.clone(), opts).expect("fresh record"))
        .collect();
    let modes = [Fresh, Frontend, Both];
    for mode in modes {
        sample(inputs, &expected, mode, opts);
    }
    if cfg!(debug_assertions) {
        return;
    }
    let mut samples = Vec::new();
    for order in ORDERS.into_iter().cycle().take(12) {
        let mut row = [0; 3];
        for index in order {
            row[index] = sample(inputs, &expected, modes[index], opts);
        }
        samples.push(row);
    }
    let level = opts.opt_level.name();
    println!("scratch-ns {label} {level} {samples:?}");
}

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn check_paired_batches() {
    let mut small = Vec::new();
    for index in 0..16 {
        let mut input = raw(X86_64_LINUX, true);
        input.body.symbol = format!("caller_{index}");
        small.push(verified(input));
    }
    let mut mixed = small.clone();
    mixed[0] = verified(chain(64));
    for opt_level in [OptLevel::None, OptLevel::Speed] {
        let opts = Options {
            opt_level,
            ..options()
        };
        measure("small", &small, opts);
        measure("large-first", &mixed, opts);
    }
}

#[test]
fn scratch_preserves_records_across_targets_and_options() {
    check_mixed_inputs();
}

#[test]
fn scratch_releases_retained_block_storage_on_refusal() {
    check_block_capacity();
}

#[test]
fn scratch_discards_partial_and_finalized_state_on_refusal() {
    check_refusals();
}

#[test]
fn scratch_matches_fresh_objects_in_paired_batches() {
    check_paired_batches();
}

fn compare_cached(cache: &mut Generator, input: RawInstance, opts: Options) -> CodeRecord {
    let (body, abis) = verified(input);
    let record = cache.generate(&body, abis.clone(), opts).expect("warm");
    let fresh = generate(body, abis, opts).expect("fresh");
    assert_eq!(record, fresh);
    assert_eq!(object_bytes(&record), object_bytes(&fresh));
    record
}

fn check_bounded_reuse() {
    let mut cache = Generator::default();
    let small = raw(X86_64_LINUX, true);
    let first = compare_cached(&mut cache, small.clone(), options());
    let warm = cache.retained();
    assert!(warm.0 && warm.1 > 0 && warm.1 <= 64);
    compare_cached(&mut cache, chain(64), options());
    assert_eq!(cache.retained(), warm);
    let mut wide = small.clone();
    let BodyKind::Function(code) = &mut wide.body.kind else {
        panic!("expected a function");
    };
    code.locals.resize(4097, super::U32);
    compare_cached(&mut cache, wide, options());
    assert_eq!(cache.retained(), warm);
    compare_cached(&mut cache, static_raw(AARCH64_LINUX), options());
    assert_eq!(cache.retained(), warm);
    assert_eq!(compare_cached(&mut cache, small, options()), first);
}

fn check_target_and_error_isolation() {
    let mut cache = Generator::default();
    let debug = Options {
        debug_lines: true,
        opt_level: OptLevel::Speed,
        ..options()
    };
    let good = raw(X86_64_LINUX, true);
    let mut cpu = good.clone();
    cpu.body.target.cpu = "not-an-x86-cpu".to_owned();
    let mut weak = good.clone();
    weak.body.symbols[0].weak = true;
    let mut path = multiline_raw(X86_64_LINUX, "path", 10);
    path.body.files[0] = "bad\0file.rs".to_owned();
    for invalid in [cpu, weak, path] {
        let expected = compare_cached(&mut cache, good.clone(), debug);
        let (body, abis) = verified(invalid);
        let error = generate(body.clone(), abis.clone(), debug).expect_err("refusal");
        assert_eq!(cache.generate(&body, abis, debug), Err(error));
        assert_eq!(cache.retained(), (false, 0));
        assert_eq!(compare_cached(&mut cache, good.clone(), debug), expected);
    }
    compare_cached(&mut cache, raw(X86_64_LINUX, false), options());
    compare_cached(&mut cache, raw(AARCH64_LINUX, false), debug);
    compare_cached(&mut cache, raw("x86_64-pc-windows-msvc", true), options());
    let mut unwind = good;
    unwind.abis.0[0].can_unwind = true;
    let frame = compare_cached(&mut cache, unwind, debug);
    assert!(has_section(&frame, SectionKind::Unwind));
}

#[test]
fn bounded_reuse_preserves_small_buffers_across_outliers() {
    check_bounded_reuse();
}

#[test]
fn bounded_reuse_respects_target_changes_and_discards_errors() {
    check_target_and_error_isolation();
}

fn check_expanded_ir() {
    let mut cache = Generator::default();
    let small = raw(X86_64_LINUX, true);
    let expected = compare_cached(&mut cache, small.clone(), options());
    let mut input = multiline_raw(X86_64_LINUX, "wide_ir", 1);
    let BodyKind::Function(code) = &mut input.body.kind else {
        panic!("expected a function");
    };
    let statements = &mut code.blocks[0].statements;
    let repeat = statements[0].clone();
    statements.resize(4096, repeat);
    compare_cached(&mut cache, input, options());
    assert_eq!(cache.retained(), (true, 0));
    assert_eq!(compare_cached(&mut cache, small, options()), expected);
    assert!(cache.retained().1 > 0);
}

#[test]
fn bounded_reuse_evicts_an_expanded_single_block() {
    check_expanded_ir();
}
