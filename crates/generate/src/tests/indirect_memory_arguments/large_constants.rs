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

fn large_constant_call_instance() -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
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
    (code, large_constants(), vec![outer, callee], symbols)
}

fn large_constants() -> Vec<Constant> {
    vec![Constant {
        layout: BIG128,
        value: ConstValue::Indirect {
            alloc: AllocId(0),
            offset: 0,
        },
    }]
}

fn large_allocation() -> Allocation {
    Allocation {
        bytes: (0u8..128).collect(),
        align: 8,
        mutable: false,
        relocations: Vec::new(),
    }
}

fn check_large_indirect_constant_call_lowers() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let (code, constants, abis, symbols) = large_constant_call_instance();
        let record = compile_with_allocations(
            triple,
            code,
            constants,
            abis,
            symbols,
            vec![large_allocation()],
        )
        .expect("a large pointer-indirect constant call lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(super::x86::copies_128_bytes_in_a_loop(&text));
        }
    }
}

#[test]
fn large_indirect_constant_call_lowers() {
    check_large_indirect_constant_call_lowers();
}
