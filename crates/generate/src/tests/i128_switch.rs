use instance::abi::{AbiId, AbiRecord, AbiRecords, Convention};
use instance::body::{BodyKind, Code};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{SwitchCase, TerminatorKind};
use instance::verify::verify;

use super::i128_abi::{I128, constant_raw, direct, has_sequence, position, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";

fn switch_code() -> Code {
    let hit_statement = Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Constant(ConstId(1))),
        },
    };
    let miss_statement = Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Constant(ConstId(2))),
        },
    };
    let mut hit = block(TerminatorKind::Return);
    hit.statements.push(hit_statement);
    let mut miss = block(TerminatorKind::Return);
    miss.statements.push(miss_statement);
    let source = block(TerminatorKind::Switch {
        value: Operand::Copy(place(1)),
        cases: vec![SwitchCase {
            value: 0x1234_5678_9abc_def0_fedc_ba98_7654_3210,
            target: BlockId(1),
        }],
        otherwise: BlockId(2),
    });
    Code {
        abi: AbiId(0),
        locals: vec![I128, I128],
        arg_count: 1,
        blocks: vec![source, hit, miss],
    }
}

fn switch_raw(triple: &str) -> RawInstance {
    let mut raw = constant_raw(triple);
    raw.body.symbol = "switch".to_owned();
    raw.body.kind = BodyKind::Function(switch_code());
    raw.body.constants = vec![
        Constant {
            layout: I128,
            value: ConstValue::Scalar(ConstScalar::Int(0)),
        },
        Constant {
            layout: I128,
            value: ConstValue::Scalar(ConstScalar::Int(1)),
        },
        Constant {
            layout: I128,
            value: ConstValue::Scalar(ConstScalar::Int(2)),
        },
    ];
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: vec![direct()],
        ret: direct(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }]);
    raw
}

fn switch_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = switch_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 switch instance verifies");
    generate(body, abis, options())
}

fn check_i128_switches_compare_all_128_bits() {
    let low = [0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe];
    let high = [0xf0, 0xde, 0xbc, 0x9a, 0x78, 0x56, 0x34, 0x12];

    let linux = switch_record(X86_64_LINUX).expect("Linux i128 switch generation succeeds");
    let text = text_bytes(&object_bytes(&linux));
    let low_position = position(&text, &[0x48, 0xb8])
        .filter(|at| text.get(at + 2..at + 10) == Some(&low))
        .expect("Linux does not materialize the low switch half in rax");
    let high_position = position(&text, &[0x48, 0xb9])
        .filter(|at| text.get(at + 2..at + 10) == Some(&high))
        .expect("Linux does not materialize the high switch half in rcx");
    assert!(
        low_position < high_position,
        "Linux writes the high switch half before the low half: {text:02x?}"
    );
    for (name, sequence) in [
        ("low-half xor", &[0x48, 0x33, 0xf8][..]),
        ("high-half xor", &[0x48, 0x33, 0xf1][..]),
        ("combined-half or", &[0x48, 0x0b, 0xfe][..]),
    ] {
        assert!(
            has_sequence(&text, sequence),
            "Linux misses the i128 switch {name}: {text:02x?}"
        );
    }

    let windows = switch_record(X86_64_WINDOWS).expect("Windows i128 switch generation succeeds");
    let text = text_bytes(&object_bytes(&windows));
    let low_position = position(&text, &[0x48, 0xb8])
        .filter(|at| text.get(at + 2..at + 10) == Some(&low))
        .expect("Windows does not materialize the low switch half in rax");
    let high_position = position(&text, &[0x48, 0xbe])
        .filter(|at| text.get(at + 2..at + 10) == Some(&high))
        .expect("Windows does not materialize the high switch half in rsi");
    assert!(
        low_position < high_position,
        "Windows writes the high switch half before the low half: {text:02x?}"
    );
    for (name, sequence) in [
        ("low-half xor", &[0x48, 0x33, 0xc8][..]),
        ("high-half xor", &[0x48, 0x33, 0xd6][..]),
        ("combined-half or", &[0x48, 0x0b, 0xca][..]),
    ] {
        assert!(
            has_sequence(&text, sequence),
            "Windows misses the i128 switch {name}: {text:02x?}"
        );
    }

    let record = switch_record(AARCH64_LINUX).expect("AArch64 i128 switch generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    let low_group = [
        0x0f, 0x42, 0x86, 0xd2, 0x8f, 0xca, 0xae, 0xf2, 0x0f, 0x53, 0xd7, 0xf2, 0x8f, 0xdb, 0xff,
        0xf2,
    ];
    let high_group = [
        0x02, 0xde, 0x9b, 0xd2, 0x82, 0x57, 0xb3, 0xf2, 0x02, 0xcf, 0xca, 0xf2, 0x82, 0x46, 0xe2,
        0xf2,
    ];
    let low_position = position(&text, &low_group).unwrap_or_else(|| {
        panic!("AArch64 does not write the low switch half to x15: {text:02x?}")
    });
    let high_position = position(&text, &high_group).unwrap_or_else(|| {
        panic!("AArch64 does not write the high switch half to x2: {text:02x?}")
    });
    assert!(
        low_position < high_position,
        "AArch64 writes the high switch half before the low half: {text:02x?}"
    );
    for (name, sequence) in [
        ("low-half compare", &[0x1f, 0x00, 0x0f, 0xeb][..]),
        (
            "high-half conditional compare",
            &[0x20, 0x00, 0x42, 0xfa][..],
        ),
    ] {
        assert!(
            has_sequence(&text, sequence),
            "AArch64 misses the i128 switch {name}: {text:02x?}"
        );
    }
}

#[test]
fn i128_switches_compare_all_128_bits() {
    check_i128_switches_compare_all_128_bits();
}
