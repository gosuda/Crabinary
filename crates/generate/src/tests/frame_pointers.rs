use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::key::{OptLevel, Options};
use instance::layout::LayoutTable;
use instance::mir::{Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, SectionKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{LOC, U32, block, layout, object_bytes, place};
use crate::{CodeRecord, generate};

fn identity_abi() -> AbiRecord {
    let direct = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    AbiRecord {
        convention: Convention::C,
        args: vec![direct.clone()],
        ret: direct,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn identity_code() -> Code {
    let mut source = block(instance::terminator::TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(1))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![U32, U32],
        arg_count: 1,
        blocks: vec![source],
    }
}

fn speed_options() -> Options {
    Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: false,
    }
}

fn identity_record(triple: &str, cpu: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let body = Body {
        kind: BodyKind::Function(identity_code()),
        symbol: "identity".to_owned(),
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
            triple: triple.to_owned(),
            cpu: cpu.to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate frame pointer test")),
        body,
        abis: AbiRecords(vec![identity_abi()]),
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the identity instance verifies");
    generate(body, abis, speed_options())
}

fn text_bytes(object_bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(object_bytes).expect("the identity object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == SectionKind::Text)
        .expect("the identity object has a text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn instruction_at(bytes: &[u8], instruction: [u8; 4]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|part| part == instruction)
        .map(|index| index / 4)
}

fn preserves_aarch64_frame_pointer(bytes: &[u8]) -> bool {
    const STP_X29_X30: [u8; 4] = [0xfd, 0x7b, 0xbf, 0xa9];
    const MOV_X29_SP: [u8; 4] = [0xfd, 0x03, 0x00, 0x91];
    const LDP_X29_X30: [u8; 4] = [0xfd, 0x7b, 0xc1, 0xa8];
    const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6];
    let Some(store) = instruction_at(bytes, STP_X29_X30) else {
        return false;
    };
    let Some(frame) = instruction_at(bytes, MOV_X29_SP) else {
        return false;
    };
    let Some(load) = instruction_at(bytes, LDP_X29_X30) else {
        return false;
    };
    let Some(ret) = instruction_at(bytes, RET) else {
        return false;
    };
    store < frame && frame < load && load < ret
}

fn check_aarch64_linux_speed_code_preserves_the_frame_pointer() {
    let record = identity_record("aarch64-unknown-linux-gnu", "generic")
        .expect("AArch64 Linux identity generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        preserves_aarch64_frame_pointer(&text),
        "AArch64 Linux speed code does not preserve x29: {text:02x?}"
    );
}

#[test]
fn aarch64_linux_speed_code_preserves_the_frame_pointer() {
    check_aarch64_linux_speed_code_preserves_the_frame_pointer();
}

fn check_aarch64_freebsd_speed_code_omits_the_frame_pointer() {
    let record = identity_record("aarch64-unknown-freebsd", "generic")
        .expect("AArch64 FreeBSD identity generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        !preserves_aarch64_frame_pointer(&text),
        "AArch64 FreeBSD speed code unexpectedly preserves x29: {text:02x?}"
    );
}

#[test]
fn aarch64_freebsd_speed_code_omits_the_frame_pointer() {
    check_aarch64_freebsd_speed_code_omits_the_frame_pointer();
}
