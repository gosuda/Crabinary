use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::key::{OptLevel, Options};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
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

fn checked_options() -> Options {
    Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    }
}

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

fn base_layouts() -> LayoutTable {
    let usize_int = Scalar::Int {
        bits: 64,
        signed: false,
    };
    LayoutTable(vec![
        layout(),
        scalar_layout(8, Scalar::Pointer, Some(U32)),
        scalar_layout(8, usize_int, None),
        scalar_layout(8, Scalar::Pointer, None),
    ])
}

fn compile_checked(
    triple: &str,
    code: Code,
    layouts: LayoutTable,
    constants: Vec<Constant>,
    abis: Vec<AbiRecord>,
) -> Result<CodeRecord, Capability> {
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "entry".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts,
        constants,
        allocations: Vec::new(),
        symbols: Vec::new(),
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
    generate(verified, abis, checked_options())
}

fn text_section(record: &CodeRecord) -> Vec<u8> {
    let bytes = object_bytes(record);
    let parsed = object::File::parse(&bytes).expect("the generated object parses");
    let section = parsed
        .sections()
        .find(|sec| sec.kind() == SectionKind::Text)
        .expect("the object contains a text section");
    section.data().expect("the text section has data").to_vec()
}

fn indirect_call_instance(can_unwind: bool) -> (Code, Vec<AbiRecord>) {
    let u32_arg = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    let fn_arg = ArgAbi {
        layout: FN_PTR,
        mode: PassMode::Direct(Extension::None),
    };
    let outer = AbiRecord {
        convention: Convention::C,
        args: vec![fn_arg, u32_arg.clone()],
        ret: u32_arg.clone(),
        variadic: false,
        fixed_count: 2,
        can_unwind: false,
    };
    let target_abi = AbiRecord {
        convention: Convention::C,
        args: vec![u32_arg.clone()],
        ret: u32_arg,
        variadic: false,
        fixed_count: 1,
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
    bytes.chunks_exact(4).any(|word| {
        let inst = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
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
    let x86 = compile_checked(
        X86_64_LINUX,
        x86_code,
        base_layouts(),
        Vec::new(),
        x86_abis,
    )
    .expect("x86-64 indirect call lowers");
    assert!(x86.relocations().is_empty());
    assert!(has_x86_indirect_call(&text_section(&x86)));

    let (arm_code, arm_abis) = indirect_call_instance(false);
    let arm = compile_checked(
        AARCH64_LINUX,
        arm_code,
        base_layouts(),
        Vec::new(),
        arm_abis,
    )
    .expect("AArch64 indirect call lowers");
    assert!(arm.relocations().is_empty());
    assert!(has_aarch64_blr(&text_section(&arm)));
}

fn check_unwinding_indirect_call_reports_unwind_capability() {
    let (code, abis) = indirect_call_instance(true);
    let err = compile_checked(
        X86_64_LINUX,
        code,
        base_layouts(),
        Vec::new(),
        abis,
    )
    .expect_err("unwinding indirect ABI is refused");
    assert_eq!(err.name(), "unwind");
}

fn deref_offset_and_copy_code() -> (Code, Vec<Constant>, Vec<AbiRecord>) {
    let ptr_arg = ArgAbi {
        layout: PTR_U32,
        mode: PassMode::Direct(Extension::None),
    };
    let count_arg = ArgAbi {
        layout: USIZE,
        mode: PassMode::Direct(Extension::None),
    };
    let ret_arg = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![ptr_arg.clone(), ptr_arg, count_arg],
        ret: ret_arg,
        variadic: false,
        fixed_count: 3,
        can_unwind: false,
    };
    let deref_p = |local: u32| Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::Deref,
            layout: U32,
        }],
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
        Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: place(4),
                value: Rvalue::Binary {
                    op: BinaryOp::Offset,
                    left: Operand::Copy(place(2)),
                    right: Operand::Constant(ConstId(0)),
                },
            },
        },
        Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: place(5),
                value: Rvalue::Use(Operand::Copy(deref_p(4))),
            },
        },
        Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: place(6),
                value: Rvalue::AddressOf(place(5)),
            },
        },
        Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: deref_p(6),
                value: Rvalue::Binary {
                    op: BinaryOp::Add,
                    left: Operand::Copy(deref_p(6)),
                    right: Operand::Constant(ConstId(1)),
                },
            },
        },
        Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: place(0),
                value: Rvalue::Use(Operand::Copy(place(5))),
            },
        },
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
        let record = compile_checked(
            triple,
            code,
            base_layouts(),
            constants,
            abis,
        )
        .expect("pointer offset, deref, stack address-of and copy_nonoverlapping lower");
        assert!(!text_section(&record).is_empty());
    }
}

#[test]
fn indirect_call_emits_register_call_without_relocations() {
    check_indirect_call_emits_register_call_without_relocations();
}

#[test]
fn unwinding_indirect_call_reports_unwind_capability() {
    check_unwinding_indirect_call_reports_unwind_capability();
}

#[test]
fn deref_offset_address_of_and_copy_nonoverlapping_lower() {
    check_deref_offset_address_of_and_copy_nonoverlapping_lower();
}
