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
use object::BinaryFormat;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::single;
use super::{
    AARCH64_LINUX, LOC, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place,
};

const PARTIAL: LayoutId = LayoutId(0);
const U8: LayoutId = LayoutId(1);

fn partial_layouts(size: u64) -> LayoutTable {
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

fn cast_mode(cast: CastTarget) -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast,
    }
}

fn partial_abi(mode: PassMode) -> AbiRecord {
    let arg = ArgAbi {
        layout: PARTIAL,
        mode: mode.clone(),
    };
    AbiRecord {
        convention: Convention::Rust,
        args: vec![arg.clone()],
        ret: arg,
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }
}

fn lower_partial(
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

fn partial_raw(triple: &str, size: u64) -> RawInstance {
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
    let mode = cast_mode(word_cast(size));
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate partial cast test")),
        body,
        abis: AbiRecords(vec![partial_abi(mode.clone()), partial_abi(mode)]),
    }
}

fn partial_record(
    triple: &str,
    size: u64,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let raw = partial_raw(triple, size);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the partial cast instance verifies");
    crate::generate(body, abis, options())
}

fn check_short_final_integer_piece_uses_full_physical_words() {
    for size in [1, 2, 3, 5, 6, 7, 8, 9, 12, 20] {
        let signature = lower_partial(size, cast_mode(word_cast(size))).unwrap_or_else(|_| {
            panic!("a short final integer piece for size {size} does not lower")
        });
        let count = size.div_ceil(8) as usize;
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

fn check_partial_cast_objects_cover_linux_hosts() {
    for (triple, format) in [
        (X86_64_LINUX, BinaryFormat::Elf),
        (AARCH64_LINUX, BinaryFormat::Elf),
    ] {
        for size in [3, 12] {
            let record = partial_record(triple, size).expect("partial cast generation succeeds");
            let bytes = object_bytes(&record);
            let object = object::File::parse(bytes.as_slice()).expect("the object parses");
            assert_eq!(
                object.format(),
                format,
                "wrong object format for {triple} size {size}"
            );
        }
    }
}

#[test]
fn short_final_integer_piece_uses_full_physical_words() {
    check_short_final_integer_piece_uses_full_physical_words();
}

#[test]
fn only_integer_rests_may_end_short() {
    check_only_integer_rests_may_end_short();
}

#[test]
fn partial_cast_objects_cover_linux_hosts() {
    check_partial_cast_objects_cover_linux_hosts();
}
