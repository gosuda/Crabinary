use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{BodyKind, Code};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;

use super::i128_abi::{relocation_names, second_raw, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};

const FLOAT: LayoutId = LayoutId(0);
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn float_layout(bits: u16) -> Layout {
    Layout {
        size: u64::from(bits / 8),
        align: u64::from(bits / 8),
        repr: Repr::Scalar(Scalar::Float { bits }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn direct() -> ArgAbi {
    ArgAbi {
        layout: FLOAT,
        mode: PassMode::Direct(Extension::None),
    }
}

fn remainder_code() -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Binary {
                op: BinaryOp::Rem,
                left: Operand::Copy(place(1)),
                right: Operand::Copy(place(2)),
            },
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![FLOAT; 3],
        arg_count: 2,
        blocks: vec![source],
    }
}

fn remainder_raw(triple: &str, float_bits: u16) -> RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "floatrem".to_owned();
    raw.body.kind = BodyKind::Function(remainder_code());
    raw.body.layouts = LayoutTable(vec![float_layout(float_bits)]);
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: vec![direct(), direct()],
        ret: direct(),
        variadic: false,
        fixed_count: 2,
        promoted: Vec::new(),
        can_unwind: false,
    }]);
    raw
}

fn remainder_record(
    triple: &str,
    float_bits: u16,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = remainder_raw(triple, float_bits);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the float remainder instance verifies");
    generate(body, abis, options())
}

fn has_x86_indirect_helper_call(text: &[u8]) -> bool {
    text.windows(9).any(|window| {
        if window[0] != 0x48 || window[1] != 0x8b || window[2] & 0xc7 != 5 {
            return false;
        }
        let register = (window[2] >> 3) & 7;
        let call_modrm = window[8];
        window[7] == 0xff && call_modrm & 0x38 == 0x10 && call_modrm & 7 == register
    })
}

fn has_aarch64_indirect_helper_call(text: &[u8]) -> bool {
    text.as_chunks::<4>().0.windows(3).any(|window| {
        let adrp = u32::from_le_bytes(window[0]);
        let load = u32::from_le_bytes(window[1]);
        let branch = u32::from_le_bytes(window[2]);
        if adrp & 0x9f00_0000 != 0x9000_0000 {
            return false;
        }
        let register = adrp & 31;
        load & 0xffc0_0000 == 0xf940_0000
            && load & 31 == register
            && (load >> 5) & 31 == register
            && branch & 0xffff_fc1f == 0xd63f_0000
            && (branch >> 5) & 31 == register
    })
}

fn has_indirect_helper_call(triple: &str, text: &[u8]) -> bool {
    if triple.starts_with("x86_64") {
        has_x86_indirect_helper_call(text)
    } else {
        has_aarch64_indirect_helper_call(text)
    }
}

fn check_float_remainder(triple: &str, float_bits: u16) {
    let record =
        remainder_record(triple, float_bits).expect("scalar float remainder generation succeeds");
    let bytes = object_bytes(&record);
    let names = relocation_names(&bytes);
    let base = if float_bits == 32 { "fmodf" } else { "fmod" };
    let expected = if triple.contains("apple") {
        format!("_{base}")
    } else {
        base.to_owned()
    };
    assert!(
        names.iter().any(|name| name == &expected),
        "{triple} f{float_bits} remainder does not name the pinned runtime helper: {names:?}"
    );
    assert!(
        names
            .iter()
            .all(|name| name == &expected || name == &format!(".refptr.{expected}")),
        "{triple} f{float_bits} remainder emits an unexpected relocation: {names:?}"
    );
    let text = text_bytes(&bytes);
    assert!(
        has_indirect_helper_call(triple, &text),
        "{triple} f{float_bits} remainder does not call through the runtime-helper address: {text:02x?}"
    );
}

fn check_float_remainders() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        check_float_remainder(triple, 32);
        check_float_remainder(triple, 64);
    }
}

#[test]
fn float_remainders_call_the_target_width_runtime_operation() {
    check_float_remainders();
}
