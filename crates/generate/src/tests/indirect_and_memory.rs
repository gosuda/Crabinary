use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants,
};
use instance::mir::{
    BinaryOp, BlockId, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue, Statement,
    StatementKind,
};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, SectionKind};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{
    AARCH64_LINUX, LOC, U32, X86_64_LINUX, block, cpu_for_triple, layout, object_bytes, place,
};
use crate::{CodeRecord, generate};

const PTR_U32: LayoutId = LayoutId(1);
const USIZE: LayoutId = LayoutId(2);
const FN_PTR: LayoutId = LayoutId(3);
const U128: LayoutId = LayoutId(4);
const BOX_U128: LayoutId = LayoutId(5);

fn scalar_layout(size: u64, repr: Scalar, pointee: Option<LayoutId>) -> Layout {
    Layout {
        size,
        align: size,
        repr: Repr::Scalar(repr),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee,
    }
}

fn assign(target: Place, value: Rvalue) -> Statement {
    Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: target,
            value,
        },
    }
}

fn direct_arg(id: LayoutId) -> ArgAbi {
    ArgAbi {
        layout: id,
        mode: PassMode::Direct(Extension::None),
    }
}

fn base_layouts() -> LayoutTable {
    let usize_int = Scalar::Int {
        bits: 64,
        signed: false,
    };
    let u128_int = Scalar::Int {
        bits: 128,
        signed: false,
    };
    let box_fields = vec![
        Field {
            offset: 0,
            layout: U32,
        },
        Field {
            offset: 16,
            layout: U128,
        },
    ];
    let box_u128 = Layout {
        size: 32,
        align: 16,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Offsets(box_fields),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    };
    LayoutTable(vec![
        layout(),
        scalar_layout(8, Scalar::Pointer, Some(U32)),
        scalar_layout(8, usize_int, None),
        scalar_layout(8, Scalar::Pointer, None),
        scalar_layout(16, u128_int, None),
        box_u128,
    ])
}

fn compile_checked(
    triple: &str,
    code: Code,
    constants: Vec<Constant>,
    abis: Vec<AbiRecord>,
) -> Result<CodeRecord, Capability> {
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "entry".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: base_layouts(),
        constants,
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate indirect memory test")),
        body,
        abis: AbiRecords(abis),
    };
    let pin = raw.pin;
    let (verified, abis) = verify(raw, &pin).expect("the indirect-memory instance verifies");
    generate(verified, abis, super::checked_options())
}

fn text_section(record: &CodeRecord) -> Vec<u8> {
    let bytes = object_bytes(record);
    let parsed = object::File::parse(bytes.as_slice()).expect("the generated object parses");
    let section = parsed
        .sections()
        .find(|sec| sec.kind() == SectionKind::Text)
        .expect("the object contains a text section");
    section.data().expect("the text section has data").to_vec()
}

fn indirect_call_instance(can_unwind: bool) -> (Code, Vec<AbiRecord>) {
    let outer = AbiRecord {
        convention: Convention::C,
        args: vec![direct_arg(FN_PTR), direct_arg(U32)],
        ret: direct_arg(U32),
        variadic: false,
        fixed_count: 2,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let target_abi = AbiRecord {
        convention: Convention::C,
        args: vec![direct_arg(U32)],
        ret: direct_arg(U32),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind,
    };
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Indirect {
            pointer: Operand::Copy(place(1)),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(place(2))],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32, FN_PTR, U32],
        arg_count: 2,
        blocks: vec![call_block, block(TerminatorKind::Return)],
    };
    (code, vec![outer, target_abi])
}

fn has_aarch64_blr(bytes: &[u8]) -> bool {
    bytes.as_chunks::<4>().0.iter().any(|word| {
        let inst = u32::from_le_bytes(*word);
        inst & 0xffff_fc1f == 0xd63f_0000
    })
}

fn has_x86_indirect_call(bytes: &[u8]) -> bool {
    bytes
        .windows(2)
        .any(|pair| pair[0] == 0xff && (pair[1] & 0xf8) == 0xd0)
}

fn check_indirect_call_emits_register_call_without_relocations() {
    let (x86_code, x86_abis) = indirect_call_instance(false);
    let x86 = compile_checked(X86_64_LINUX, x86_code, Vec::new(), x86_abis)
        .expect("x86-64 indirect call lowers");
    assert_eq!(x86.relocations(), []);
    assert!(has_x86_indirect_call(&text_section(&x86)));

    let (arm_code, arm_abis) = indirect_call_instance(false);
    let arm = compile_checked(AARCH64_LINUX, arm_code, Vec::new(), arm_abis)
        .expect("AArch64 indirect call lowers");
    assert_eq!(arm.relocations(), []);
    assert!(has_aarch64_blr(&text_section(&arm)));
}

fn check_unwinding_indirect_call_emits_eh_frame_on_linux_elf() {
    let (x86_code, x86_abis) = indirect_call_instance(true);
    let x86 = compile_checked(X86_64_LINUX, x86_code, Vec::new(), x86_abis)
        .expect("Linux x86-64 unwinding indirect ABI lowers");
    assert!(x86.sections().iter().any(|sec| sec.name == ".eh_frame"));
    let (arm_code, arm_abis) = indirect_call_instance(true);
    let arm = compile_checked(AARCH64_LINUX, arm_code, Vec::new(), arm_abis)
        .expect("Linux AArch64 unwinding indirect ABI lowers");
    assert!(arm.sections().iter().any(|sec| sec.name == ".eh_frame"));
    assert!(has_aarch64_blr(&text_section(&arm)));
}

fn deref_u32(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::Deref,
            layout: U32,
        }],
    }
}

fn deref_offset_and_copy_code() -> (Code, Vec<Constant>, Vec<AbiRecord>) {
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![direct_arg(PTR_U32), direct_arg(PTR_U32), direct_arg(USIZE)],
        ret: direct_arg(U32),
        variadic: false,
        fixed_count: 3,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let mut entry = block(TerminatorKind::Return);
    entry.statements = vec![
        Statement {
            loc: LOC,
            kind: StatementKind::CopyNonOverlapping {
                source: Operand::Copy(place(1)),
                destination: Operand::Copy(place(2)),
                count: Operand::Copy(place(3)),
            },
        },
        assign(
            place(4),
            Rvalue::Binary {
                op: BinaryOp::Offset,
                left: Operand::Copy(place(2)),
                right: Operand::Constant(ConstId(0)),
            },
        ),
        assign(place(5), Rvalue::Use(Operand::Copy(deref_u32(4)))),
        assign(place(6), Rvalue::AddressOf(place(5))),
        assign(
            deref_u32(6),
            Rvalue::Binary {
                op: BinaryOp::Add,
                left: Operand::Copy(deref_u32(6)),
                right: Operand::Constant(ConstId(1)),
            },
        ),
        assign(place(0), Rvalue::Use(Operand::Copy(place(5)))),
    ];
    let constants = vec![
        Constant {
            layout: USIZE,
            value: ConstValue::Scalar(ConstScalar::Int(2)),
        },
        Constant {
            layout: U32,
            value: ConstValue::Scalar(ConstScalar::Int(9)),
        },
    ];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32, PTR_U32, PTR_U32, USIZE, PTR_U32, U32, PTR_U32],
        arg_count: 3,
        blocks: vec![entry],
    };
    (code, constants, vec![abi])
}

fn check_deref_offset_address_of_and_copy_nonoverlapping_lower() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let (code, constants, abis) = deref_offset_and_copy_code();
        let record = compile_checked(triple, code, constants, abis)
            .expect("pointer offset, deref, stack address-of and copy_nonoverlapping lower");
        assert_ne!(text_section(&record).len(), 0);
    }
}

fn i128_aggregate_indirect_code() -> (Code, Vec<Constant>, Vec<AbiRecord>) {
    let outer = AbiRecord {
        convention: Convention::Rust,
        args: vec![direct_arg(FN_PTR)],
        ret: direct_arg(U128),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let callee = AbiRecord {
        convention: Convention::Rust,
        args: vec![direct_arg(U128)],
        ret: direct_arg(U128),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let field_u128 = Place {
        local: LocalId(2),
        projection: vec![Projection {
            kind: ProjectionKind::Field(1),
            layout: U128,
        }],
    };
    let mut b0 = block(TerminatorKind::Call {
        callee: Callee::Indirect {
            pointer: Operand::Copy(place(1)),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(field_u128.clone())],
        destination: field_u128.clone(),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    b0.statements.push(assign(
        place(2),
        Rvalue::Aggregate {
            variant: 0,
            union_field: None,
            fields: vec![Operand::Constant(ConstId(0)), Operand::Constant(ConstId(1))],
        },
    ));
    let mut b1 = block(TerminatorKind::Return);
    b1.statements
        .push(assign(place(0), Rvalue::Use(Operand::Copy(field_u128))));
    let constants = vec![
        Constant {
            layout: U32,
            value: ConstValue::Scalar(ConstScalar::Int(7)),
        },
        Constant {
            layout: U128,
            value: ConstValue::Scalar(ConstScalar::Int(0x1234_5678_9abc_def0_fedc_ba98_7654_3210)),
        },
    ];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U128, FN_PTR, BOX_U128],
        arg_count: 1,
        blocks: vec![b0, b1],
    };
    (code, constants, vec![outer, callee])
}

fn check_i128_aggregate_projection_and_indirect_call_lower() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let (code, constants, abis) = i128_aggregate_indirect_code();
        let record = compile_checked(triple, code, constants, abis)
            .expect("full-width i128 aggregate projection and indirect call lower");
        assert_eq!(record.relocations(), []);
        assert_ne!(text_section(&record).len(), 0);
    }
}

#[test]
fn indirect_call_emits_register_call_without_relocations() {
    check_indirect_call_emits_register_call_without_relocations();
}

#[test]
fn unwinding_indirect_call_emits_eh_frame_on_linux_elf() {
    check_unwinding_indirect_call_emits_eh_frame_on_linux_elf();
}

#[test]
fn deref_offset_address_of_and_copy_nonoverlapping_lower() {
    check_deref_offset_address_of_and_copy_nonoverlapping_lower();
}

#[test]
fn i128_aggregate_projection_and_indirect_call_lower() {
    check_i128_aggregate_projection_and_indirect_call_lower();
}
