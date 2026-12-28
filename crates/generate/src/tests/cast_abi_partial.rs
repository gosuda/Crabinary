use cranelift_codegen::ir::types;
use cranelift_codegen::isa::CallConv;
use instance::abi::{
    AbiId, AbiRecord, AbiRecords, ArgAbi, CastTarget, Convention, PassMode, Reg, RegKind,
};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::layout::{Fields, LayoutId, LayoutTable, Repr, Scalar, Tail};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::ObjectSection;
use object::{BinaryFormat, Object, SectionKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::single;
use super::{
    AARCH64_LINUX, LOC, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place,
};

const PARTIAL: LayoutId = LayoutId(0);
const U8: LayoutId = LayoutId(1);
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const AARCH64_ANDROID: &str = "aarch64-linux-android";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";

pub(super) fn partial_layouts(size: u64) -> LayoutTable {
    LayoutTable(vec![
        single(
            size,
            1,
            Repr::Memory(Tail::Sized),
            Fields::Array {
                element: U8,
                stride: 1,
                count: size,
            },
        ),
        single(
            1,
            1,
            Repr::Scalar(Scalar::Int {
                bits: 8,
                signed: false,
            }),
            Fields::Primitive,
        ),
    ])
}

fn word_cast(rest_size: u64) -> CastTarget {
    CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Integer,
            size: 8,
        },
        rest_size,
        rest_consecutive: false,
    }
}

pub(super) fn cast_mode(cast: CastTarget) -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast,
    }
}

pub(super) fn partial_abi(mode: PassMode) -> AbiRecord {
    let arg = ArgAbi {
        layout: PARTIAL,
        mode,
    };
    AbiRecord {
        convention: Convention::Rust,
        args: vec![arg.clone()],
        ret: arg,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

pub(super) fn lower_partial(
    size: u64,
    mode: PassMode,
) -> Result<crate::abi::CallSignature, receipt::capability::Capability> {
    crate::abi::lower(
        &partial_abi(mode),
        &partial_layouts(size),
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    )
}

fn caller_code() -> Code {
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(place(1))],
        destination: place(2),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let mut return_block = block(TerminatorKind::Return);
    return_block.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(2))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![PARTIAL, PARTIAL, PARTIAL],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

pub(super) fn partial_raw(triple: &str, size: u64, mode: PassMode) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(caller_code()),
        symbol: "partialforward".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: partial_layouts(size),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "partialcallee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        comp_dir: String::new(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate partial cast test")),
        body,
        abis: AbiRecords(vec![partial_abi(mode.clone()), partial_abi(mode)]),
    }
}

pub(super) fn partial_record(
    triple: &str,
    size: u64,
    mode: PassMode,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let raw = partial_raw(triple, size, mode);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the partial cast instance verifies");
    crate::generate(body, abis, options())
}

pub(super) fn text_bytes(bytes: &[u8]) -> Vec<u8> {
    object::File::parse(bytes)
        .expect("the object parses")
        .sections()
        .find(|section| section.kind() == SectionKind::Text)
        .and_then(|section| section.data().ok().map(<[u8]>::to_vec))
        .expect("the object has a text section")
}

#[derive(Clone, Copy)]
struct MemoryEvent {
    width: u64,
    load: bool,
    base: u8,
    offset: i64,
}

fn unscaled_memory_event(word: u32) -> Option<MemoryEvent> {
    if word & 0x3b20_0000 != 0x3800_0000 {
        return None;
    }
    let mut offset = i64::from((word >> 12) & 0x1ff);
    if offset & 0x100 != 0 {
        offset -= 0x200;
    }
    Some(MemoryEvent {
        width: 1u64 << (word >> 30),
        load: (word >> 22) & 1 == 1,
        base: ((word >> 5) & 0x1f) as u8,
        offset,
    })
}

fn exact_three_byte_copy(events: &[MemoryEvent]) -> bool {
    let [first16, first8, second16, second8] = events else {
        return false;
    };
    copy_directions(first16, first8, second16, second8)
        && copy_widths(first16, first8, second16, second8)
        && copy_placement(first16, first8, second16, second8)
}

fn copy_directions(
    first16: &MemoryEvent,
    first8: &MemoryEvent,
    second16: &MemoryEvent,
    second8: &MemoryEvent,
) -> bool {
    first16.load && first8.load && !second16.load && !second8.load
}

fn copy_widths(
    first16: &MemoryEvent,
    first8: &MemoryEvent,
    second16: &MemoryEvent,
    second8: &MemoryEvent,
) -> bool {
    first16.width == 2 && first8.width == 1 && second16.width == 2 && second8.width == 1
}

fn copy_placement(
    first16: &MemoryEvent,
    first8: &MemoryEvent,
    second16: &MemoryEvent,
    second8: &MemoryEvent,
) -> bool {
    first16.base == first8.base
        && second16.base == second8.base
        && first8.offset == first16.offset + 2
        && second8.offset == second16.offset + 2
        && (first16.base, first16.offset) != (second16.base, second16.offset)
}

pub(super) fn aarch64_exact_copy_count_after_call(text: &[u8]) -> usize {
    let mut after_call = false;
    let mut events = Vec::new();
    for word in text
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
    {
        if word == 0xd65f_03c0 {
            break;
        }
        if word & 0xffff_fc1f == 0xd63f_0000 {
            after_call = true;
            continue;
        }
        if after_call && let Some(event) = unscaled_memory_event(word) {
            events.push(event);
        }
    }
    let mut count = 0usize;
    let mut index = 0usize;
    while index + 4 <= events.len() {
        if exact_three_byte_copy(&events[index..index + 4]) {
            count += 1;
            index += 4;
        } else {
            index += 1;
        }
    }
    count
}

fn check_short_final_integer_piece_uses_full_physical_words() {
    for size in [1, 2, 3, 5, 6, 7, 8, 9, 12, 20] {
        let signature = lower_partial(size, cast_mode(word_cast(size))).unwrap_or_else(|_| {
            panic!("a short final integer piece for size {size} does not lower")
        });
        let count = usize::try_from(size.div_ceil(8)).expect("the piece count fits");
        let expected = vec![types::I64; count];
        let params = signature
            .signature
            .params
            .iter()
            .map(|param| param.value_type)
            .collect::<Vec<_>>();
        let returns = signature
            .signature
            .returns
            .iter()
            .map(|param| param.value_type)
            .collect::<Vec<_>>();
        assert_eq!(
            params, expected,
            "wrong partial argument shape for size {size}"
        );
        assert_eq!(
            returns, expected,
            "wrong partial return shape for size {size}"
        );
    }
}

fn check_prefixed_short_final_piece_uses_two_physical_words() {
    let mut cast = word_cast(3);
    cast.prefix.push(Reg {
        kind: RegKind::Integer,
        size: 8,
    });
    let signature = lower_partial(11, cast_mode(cast)).expect("the prefixed partial cast lowers");
    let params = signature
        .signature
        .params
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    assert_eq!(params, [types::I64, types::I64]);
}

fn check_only_integer_rests_may_end_short() {
    let mut float = word_cast(3);
    float.rest.kind = RegKind::Float;
    let mut vector = word_cast(3);
    vector.rest.kind = RegKind::Vector;
    for cast in [float, vector] {
        assert!(
            lower_partial(3, cast_mode(cast)).is_err(),
            "a short non-integer final piece lowers"
        );
    }
}

fn check_aarch64_copy_oracle(triple: &str, size: u64, bytes: &[u8]) {
    if triple != AARCH64_LINUX || size != 3 {
        return;
    }
    assert!(
        aarch64_exact_copy_count_after_call(&text_bytes(bytes)) >= 3,
        "the 3-byte result is not copied through bounded scratch memory"
    );
}

fn check_partial_cast_objects_cover_the_object_matrix() {
    for (triple, format) in [
        (X86_64_LINUX, BinaryFormat::Elf),
        (AARCH64_LINUX, BinaryFormat::Elf),
        (X86_64_MACOS, BinaryFormat::MachO),
        (AARCH64_MACOS, BinaryFormat::MachO),
        (X86_64_WINDOWS, BinaryFormat::Coff),
        (AARCH64_WINDOWS, BinaryFormat::Coff),
        (AARCH64_ANDROID, BinaryFormat::Elf),
        (AARCH64_IOS, BinaryFormat::MachO),
        (AARCH64_IOS_SIM, BinaryFormat::MachO),
    ] {
        for size in [3, 12] {
            let record = partial_record(triple, size, cast_mode(word_cast(size)))
                .expect("partial cast generation succeeds");
            let bytes = object_bytes(&record);
            let object = object::File::parse(bytes.as_slice()).expect("the object parses");
            assert_eq!(
                object.format(),
                format,
                "wrong object format for {triple} size {size}"
            );
            check_aarch64_copy_oracle(triple, size, &bytes);
        }
    }
}

#[test]
fn short_final_integer_piece_uses_full_physical_words() {
    check_short_final_integer_piece_uses_full_physical_words();
}

#[test]
fn prefixed_short_final_piece_uses_two_physical_words() {
    check_prefixed_short_final_piece_uses_two_physical_words();
}

#[test]
fn only_integer_rests_may_end_short() {
    check_only_integer_rests_may_end_short();
}

#[test]
fn partial_cast_objects_cover_the_object_matrix() {
    check_partial_cast_objects_cover_the_object_matrix();
}
