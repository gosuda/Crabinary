//! Large constant operands passed through pointer-indirect memory arguments.

use instance::abi::{AbiId, AbiRecord};
use instance::body::{Code, Symbol, SymbolId, SymbolKind};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstValue, Constant, RelocTarget, Relocation,
};
use instance::layout::LayoutId;
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use receipt::capability::Capability;

use super::super::{LOC, block, place};
use super::{
    AARCH64_LINUX, BIG128, X86_64_LINUX, compile_with_allocations, direct_u64, indirect,
    text_section,
};
use crate::{CodeRecord, RelocKind, SectionKind, SymbolKind as RecordSymbolKind, SymbolLinkage};

fn constant_call_instance(
    layout: LayoutId,
    offset: u64,
) -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
    let outer = AbiRecord {
        convention: instance::abi::Convention::Rust,
        args: Vec::new(),
        ret: direct_u64(),
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let callee = AbiRecord {
        convention: instance::abi::Convention::Rust,
        args: vec![indirect(layout)],
        ret: direct_u64(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let call = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Constant(ConstId(0))],
        destination: place(1),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let mut ret = block(TerminatorKind::Return);
    ret.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(1))),
        },
    });
    let code = Code {
        abi: AbiId(0),
        locals: vec![super::U64, super::U64],
        arg_count: 0,
        blocks: vec![call, ret],
    };
    let symbols = vec![Symbol {
        name: "large_constant_callee".to_owned(),
        kind: SymbolKind::Function,
        weak: false,
    }];
    (
        code,
        indirect_constants(layout, offset),
        vec![outer, callee],
        symbols,
    )
}

fn large_constant_call_instance(offset: u64) -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
    constant_call_instance(BIG128, offset)
}

fn indirect_constants(layout: LayoutId, offset: u64) -> Vec<Constant> {
    vec![Constant {
        layout,
        value: ConstValue::Indirect {
            alloc: AllocId(0),
            offset,
        },
    }]
}

fn large_allocation(backing_len: usize) -> Allocation {
    Allocation {
        bytes: (0..backing_len)
            .map(|index| u8::try_from(index).expect("the backing index fits"))
            .collect(),
        align: 8,
        mutable: false,
        relocations: Vec::new(),
    }
}

fn check_allocation_shape(record: &CodeRecord, backing_len: usize) {
    assert_eq!(record.sections().len(), 2);
    let data = &record.sections()[1];
    assert_eq!(data.name, ".rodata");
    assert_eq!(data.kind, SectionKind::ReadOnlyData);
    assert_eq!(data.align, 8);
    let expected = (0..backing_len)
        .map(|index| u8::try_from(index).expect("the backing index fits"))
        .collect::<Vec<_>>();
    assert_eq!(data.bytes, expected);
    let allocation = &record.symbols()[1];
    assert_eq!(allocation.name, "crab.alloc.0");
    assert_eq!(allocation.kind, RecordSymbolKind::Data);
    assert_eq!(allocation.linkage, SymbolLinkage::Local);
    assert_eq!(allocation.section, Some(1));
    assert_eq!(allocation.offset, 0);
    assert_eq!(
        allocation.size,
        u64::try_from(backing_len).expect("len fits")
    );
}

fn check_x86_allocation_relocations(record: &CodeRecord, text: &[u8], source_offset: u64) {
    let relocations = record
        .relocations()
        .iter()
        .filter(|relocation| relocation.symbol == 1)
        .collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    for relocation in relocations {
        assert_eq!(relocation.section, 0);
        assert_eq!(relocation.kind, RelocKind::GotPcRel4);
        assert_eq!(relocation.addend, -4);
        let offset = usize::try_from(relocation.offset).expect("relocation offset fits");
        assert_eq!(&text[offset - 3..offset], &[0x48, 0x8b, 0x05]);
        let instruction_end = offset + 4;
        if source_offset == 0 {
            assert_eq!(
                &text[instruction_end..instruction_end + 4],
                &[0x48, 0x8d, 0x0c, 0x24]
            );
        } else {
            assert_eq!(
                &text[instruction_end..instruction_end + 6],
                &[0x48, 0x05, 0x08, 0x00, 0x00, 0x00]
            );
        }
    }
}

fn check_aarch64_allocation_relocations(record: &CodeRecord) {
    let kinds = record
        .relocations()
        .iter()
        .filter(|relocation| relocation.symbol == 1)
        .map(|relocation| (relocation.kind, relocation.addend, relocation.section))
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            (RelocKind::Aarch64AdrGotPage21, 0, 0),
            (RelocKind::Aarch64Ld64GotLo12Nc, 0, 0),
            (RelocKind::Aarch64AdrGotPage21, 0, 0),
            (RelocKind::Aarch64Ld64GotLo12Nc, 0, 0),
        ]
    );
}

fn check_large_case(triple: &str, source_offset: u64, backing_len: usize) {
    let (code, constants, abis, symbols) = large_constant_call_instance(source_offset);
    let record = compile_with_allocations(
        triple,
        code,
        constants,
        abis,
        symbols,
        vec![large_allocation(backing_len)],
    )
    .expect("a large pointer-indirect constant call lowers");
    let text = text_section(&record);
    assert_ne!(text.len(), 0);
    check_allocation_shape(&record, backing_len);
    if triple == X86_64_LINUX {
        check_x86_allocation_relocations(&record, &text, source_offset);
        assert!(super::x86::copies_128_bytes_in_a_loop(&text));
    } else {
        check_aarch64_allocation_relocations(&record);
    }
}

fn check_large_indirect_constant_call_lowers() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        for (source_offset, backing_len) in [(0, 128), (8, 136)] {
            check_large_case(triple, source_offset, backing_len);
        }
    }
}

fn relocated_allocations(backing_len: usize, relocation_offset: u64) -> Vec<Allocation> {
    vec![
        Allocation {
            bytes: vec![0; backing_len],
            align: 8,
            mutable: false,
            relocations: vec![Relocation {
                offset: relocation_offset,
                target: RelocTarget::Alloc(AllocId(1)),
                addend: 0,
            }],
        },
        Allocation {
            bytes: vec![9; 16],
            align: 8,
            mutable: false,
            relocations: Vec::new(),
        },
    ]
}

fn check_relocated_allocation_shape(
    record: &CodeRecord,
    backing_len: usize,
    relocation_offset: u64,
) {
    assert_eq!(record.sections().len(), 3);
    let outer = &record.sections()[1];
    assert_eq!(outer.name, ".data.rel.ro");
    assert_eq!(outer.kind, SectionKind::ReadOnlyDataWithRel);
    assert_eq!(outer.align, 8);
    assert_eq!(outer.bytes, vec![0; backing_len]);
    let leaf = &record.sections()[2];
    assert_eq!(leaf.name, ".rodata");
    assert_eq!(leaf.kind, SectionKind::ReadOnlyData);
    assert_eq!(leaf.bytes, vec![9; 16]);
    let nested = record
        .relocations()
        .iter()
        .find(|relocation| relocation.section == 1)
        .expect("the copied allocation keeps its nested relocation");
    assert_eq!(nested.offset, relocation_offset);
    assert_eq!(nested.kind, RelocKind::Abs8);
    assert_eq!(nested.addend, 0);
    assert_eq!(nested.symbol, 2);
    assert!(
        record
            .relocations()
            .iter()
            .any(|relocation| relocation.section == 0 && relocation.symbol == 1),
        "the copy reads the emitted allocation through a text relocation"
    );
}

fn check_relocated_constant_case(
    triple: &str,
    layout: LayoutId,
    backing_len: usize,
    relocation_offset: u64,
) {
    let (code, constants, abis, symbols) = constant_call_instance(layout, 0);
    let record = compile_with_allocations(
        triple,
        code,
        constants,
        abis,
        symbols,
        relocated_allocations(backing_len, relocation_offset),
    )
    .expect("a relocation-bearing indirect constant call lowers");
    check_relocated_allocation_shape(&record, backing_len, relocation_offset);
    let text = text_section(&record);
    if triple == X86_64_LINUX && backing_len == 128 {
        assert!(super::x86::copies_128_bytes_in_a_loop(&text));
    }
    if triple == X86_64_LINUX && backing_len == 32 {
        assert!(super::x86::copies_32_bytes_from_allocation(&text));
    }
}

fn check_relocated_indirect_constants_copy_through_allocation_memory() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        check_relocated_constant_case(triple, super::BIG, 32, 24);
        check_relocated_constant_case(triple, BIG128, 128, 0);
    }
}

fn compile_relocated_boundary(
    layout: LayoutId,
    constant_offset: u64,
    relocation_offset: u64,
    mutable: bool,
) -> Result<CodeRecord, Capability> {
    let (code, constants, abis, symbols) = constant_call_instance(layout, constant_offset);
    let mut allocations = relocated_allocations(64, 0);
    allocations[0].mutable = mutable;
    allocations[0].relocations[0].offset = relocation_offset;
    compile_with_allocations(X86_64_LINUX, code, constants, abis, symbols, allocations)
}

fn check_relocated_constant_capability_boundaries() {
    for (constant_offset, relocation_offset, mutable) in
        [(0, 0, true), (4, 0, false), (56, 56, false)]
    {
        let Err(capability) =
            compile_relocated_boundary(super::BIG, constant_offset, relocation_offset, mutable)
        else {
            panic!(
                "mutable, partially overlapping, or out-of-range relocated constants stay refused"
            );
        };
        assert_eq!(capability.name(), "core");
    }
}

#[test]
fn relocated_indirect_constants_copy_through_allocation_memory() {
    check_relocated_indirect_constants_copy_through_allocation_memory();
}

#[test]
fn relocated_constant_capability_boundaries() {
    check_relocated_constant_capability_boundaries();
}

#[test]
fn large_indirect_constant_call_lowers() {
    check_large_indirect_constant_call_lowers();
}
