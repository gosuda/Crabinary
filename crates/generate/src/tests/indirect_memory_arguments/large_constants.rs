//! Large constant operands passed through pointer-indirect memory arguments.

use instance::abi::{AbiId, AbiRecord};
use instance::body::{Code, Symbol, SymbolId, SymbolKind};
use instance::constant::{AllocId, Allocation, ConstId, ConstValue, Constant};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::terminator::{Callee, TerminatorKind, UnwindAction};

use super::super::{LOC, block, place};
use super::{
    AARCH64_LINUX, BIG128, X86_64_LINUX, compile_with_allocations, direct_u64, indirect,
    text_section,
};
use crate::{CodeRecord, RelocKind, SectionKind, SymbolKind as RecordSymbolKind, SymbolLinkage};

fn large_constant_call_instance(offset: u64) -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
    let outer = AbiRecord {
        convention: instance::abi::Convention::Rust,
        args: Vec::new(),
        ret: direct_u64(),
        variadic: false,
        fixed_count: 0,
        can_unwind: false,
    };
    let callee = AbiRecord {
        convention: instance::abi::Convention::Rust,
        args: vec![indirect(BIG128)],
        ret: direct_u64(),
        variadic: false,
        fixed_count: 1,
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
    (code, large_constants(offset), vec![outer, callee], symbols)
}

fn large_constants(offset: u64) -> Vec<Constant> {
    vec![Constant {
        layout: BIG128,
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

#[test]
fn large_indirect_constant_call_lowers() {
    check_large_indirect_constant_call_lowers();
}
