use instance::abi::{AbiId, AbiRecords};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use object::{BinaryFormat, SectionKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi_hfa::{
    AARCH64_LINUX, AARCH64_MACOS, AARCH64_WINDOWS, HFA2, hfa_abi, hfa_layouts, hfa_mode,
};
use super::{LOC, block, cpu_for_triple, object_bytes, options, place};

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
        locals: vec![HFA2, HFA2, HFA2],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

fn hfa_raw(triple: &str) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(caller_code()),
        symbol: "hfaforward".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: hfa_layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "hfacallee".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate hfa cast test")),
        body,
        abis: AbiRecords(vec![hfa_abi(&hfa_mode(16)), hfa_abi(&hfa_mode(16))]),
    }
}

fn hfa_record(triple: &str) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let raw = hfa_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the homogeneous float instance verifies");
    crate::generate(body, abis, options())
}

fn text_bytes(bytes: &[u8]) -> Vec<u8> {
    object::File::parse(bytes)
        .expect("the object parses")
        .sections()
        .find(|section| section.kind() == SectionKind::Text)
        .and_then(|section| section.data().ok().map(<[u8]>::to_vec))
        .expect("the object has a text section")
}

fn floating_memory(word: u32, mask: u32, opcode: u32, register: u32) -> bool {
    word & mask == opcode && word & 0x1f == register
}

fn floating_event(word: u32) -> Option<u8> {
    let events = [
        (0xffe0_0000, 0xfc00_0000, 0, 0),
        (0xffc0_0000, 0xfd00_0000, 0, 0),
        (0xffe0_0000, 0xfc00_0000, 1, 1),
        (0xffc0_0000, 0xfd00_0000, 1, 1),
        (0xffe0_0000, 0xfc40_0000, 0, 2),
        (0xffc0_0000, 0xfd40_0000, 0, 2),
        (0xffe0_0000, 0xfc40_0000, 1, 3),
        (0xffc0_0000, 0xfd40_0000, 1, 3),
    ];
    events.iter().find_map(|(mask, opcode, register, event)| {
        floating_memory(word, *mask, *opcode, *register).then_some(*event)
    })
}

fn aarch64_event(word: u32) -> Option<u8> {
    floating_event(word).or({
        if word == 0xd63f_0000 {
            Some(4)
        } else if word == 0xd65f_03c0 {
            Some(5)
        } else {
            None
        }
    })
}

fn aarch64_float_pair_dataflow_is_ordered(text: &[u8]) -> bool {
    let sequence = [0, 1, 2, 3, 4, 0, 1, 2, 3, 5];
    let mut position = 0usize;
    for word in text
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
    {
        let Some(event) = aarch64_event(word) else {
            continue;
        };
        if event != sequence[position] {
            return false;
        }
        position += 1;
        if position == sequence.len() {
            return true;
        }
    }
    false
}

pub(super) fn check_aarch64_consecutive_float_objects_cover_the_matrix() {
    for (triple, format) in [
        (AARCH64_LINUX, BinaryFormat::Elf),
        (AARCH64_MACOS, BinaryFormat::MachO),
        (AARCH64_WINDOWS, BinaryFormat::Coff),
        ("aarch64-linux-android", BinaryFormat::Elf),
        ("aarch64-apple-ios", BinaryFormat::MachO),
        ("aarch64-apple-ios-sim", BinaryFormat::MachO),
    ] {
        let record = hfa_record(triple).expect("homogeneous float generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the object parses");
        assert_eq!(object.format(), format, "wrong object format for {triple}");
        assert!(
            aarch64_float_pair_dataflow_is_ordered(&text_bytes(&bytes)),
            "the homogeneous float pair is not forwarded and returned through d0/d1 in order"
        );
    }
}

#[test]
fn aarch64_consecutive_float_objects_cover_the_matrix() {
    check_aarch64_consecutive_float_objects_cover_the_matrix();
}
