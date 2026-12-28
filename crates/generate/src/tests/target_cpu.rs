use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::layout::LayoutTable;
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{LOC, U32, block, layout, object_bytes, options, place};
use crate::{CodeRecord, generate};

fn shift_abi() -> AbiRecord {
    let direct = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    AbiRecord {
        convention: Convention::C,
        args: vec![direct.clone(), direct.clone()],
        ret: direct,
        variadic: false,
        fixed_count: 2,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn shift_code() -> Code {
    let mut source = block(instance::terminator::TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Binary {
                op: BinaryOp::Shl,
                left: Operand::Copy(place(1)),
                right: Operand::Copy(place(2)),
            },
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![U32, U32, U32],
        arg_count: 2,
        blocks: vec![source],
    }
}

fn shift_record(cpu: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let body = Body {
        kind: BodyKind::Function(shift_code()),
        symbol: "shift_left".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable(vec![layout()]),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: cpu.to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate target cpu test")),
        body,
        abis: AbiRecords(vec![shift_abi()]),
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the shift instance verifies");
    generate(body, abis, options())
}

fn text_bytes(object_bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(object_bytes).expect("the shift object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(".text"))
        .expect("the shift object has one text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn has_shlx32(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|part| {
        part[0] == 0xc4
            && part[1] & 0x1f == 2
            && part[2] & 0x84 == 0
            && part[2] & 0x03 == 1
            && part[3] == 0xf7
    })
}

fn check_x86_64_v3_shift_left_uses_bmi2_shlx() {
    let record = shift_record("x86-64-v3").expect("x86-64-v3 shift generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        has_shlx32(&text),
        "x86-64-v3 shift left does not use a BMI2 shlx encoding: {text:02x?}"
    );
}

#[test]
fn x86_64_v3_shift_left_uses_bmi2_shlx() {
    check_x86_64_v3_shift_left_uses_bmi2_shlx();
}

fn check_an_unknown_x86_64_cpu_is_a_typed_refusal() {
    let capability = shift_record("not-an-x86-cpu").expect_err("an unknown x86 CPU is refused");
    assert_eq!(capability.owner(), receipt::capability::Owner::Generate);
    assert_eq!(capability.name(), "unknown");
}

#[test]
fn an_unknown_x86_64_cpu_is_a_typed_refusal() {
    check_an_unknown_x86_64_cpu_is_a_typed_refusal();
}
