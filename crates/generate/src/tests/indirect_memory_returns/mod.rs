//! Pointer-indirect sized-memory return lowering tests.

use instance::abi::{AbiId, AbiRecord};
use instance::body::{Symbol, SymbolId, SymbolKind};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::mir::{BlockId, Operand, Rvalue};
use instance::terminator::{Callee, TerminatorKind, UnwindAction};

use super::indirect_memory_arguments::{
    BIG, BIG32, U64, assign, compile, direct_u64, first_element, indirect, text_section,
};
use super::{AARCH64_LINUX, X86_64_LINUX, block, place};

const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const OBJECT_TRIPLES: [&str; 5] = [
    X86_64_LINUX,
    X86_64_WINDOWS,
    AARCH64_LINUX,
    AARCH64_MACOS,
    AARCH64_WINDOWS,
];
use instance::body::Code;

mod abi;
mod machine;

fn indirect_memory_return_callee_instance() -> (Code, Vec<Constant>, Vec<AbiRecord>) {
    let abi = AbiRecord {
        convention: instance::abi::Convention::Rust,
        args: vec![direct_u64()],
        ret: indirect(BIG),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let mut entry = block(TerminatorKind::Return);
    entry.statements.push(assign(
        first_element(0),
        Rvalue::Use(Operand::Copy(place(1))),
    ));
    let code = Code {
        abi: AbiId(0),
        locals: vec![BIG, U64],
        arg_count: 1,
        blocks: vec![entry],
    };
    (code, Vec::new(), vec![abi])
}

fn indirect_memory_return_call_instance() -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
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
        args: vec![direct_u64()],
        ret: indirect(BIG),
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
    ret.statements.push(assign(
        place(0),
        Rvalue::Use(Operand::Copy(first_element(1))),
    ));
    let constants = vec![Constant {
        layout: U64,
        value: ConstValue::Scalar(ConstScalar::Int(7)),
    }];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, BIG],
        arg_count: 0,
        blocks: vec![call, ret],
    };
    let symbols = vec![Symbol {
        name: "indirect_return_callee".to_owned(),
        kind: SymbolKind::Function,
        weak: false,
    }];
    (code, constants, vec![outer, callee], symbols)
}

fn over_aligned_indirect_memory_return_call_instance()
-> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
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
        args: vec![direct_u64()],
        ret: indirect(BIG32),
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
    ret.statements.push(assign(
        place(0),
        Rvalue::Use(Operand::Copy(first_element(1))),
    ));
    let constants = vec![Constant {
        layout: U64,
        value: ConstValue::Scalar(ConstScalar::Int(7)),
    }];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, BIG32],
        arg_count: 0,
        blocks: vec![call, ret],
    };
    let symbols = vec![Symbol {
        name: "over_aligned_indirect_return_callee".to_owned(),
        kind: SymbolKind::Function,
        weak: false,
    }];
    (code, constants, vec![outer, callee], symbols)
}

fn check_indirect_memory_return_callee_lowers() {
    for triple in OBJECT_TRIPLES {
        let (code, constants, abis) = indirect_memory_return_callee_instance();
        let record = compile(triple, code, constants, abis, Vec::new())
            .expect("a pointer-indirect memory return callee lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(machine::x86_callee_uses_hidden_return_memory(&text, false));
        } else if triple == X86_64_WINDOWS {
            assert!(machine::x86_callee_uses_hidden_return_memory(&text, true));
        } else {
            assert!(machine::aarch64_callee_uses_hidden_return_memory(&text));
        }
    }
}

fn check_indirect_memory_return_call_lowers() {
    for triple in OBJECT_TRIPLES {
        let (code, constants, abis, symbols) = indirect_memory_return_call_instance();
        let record = compile(triple, code, constants, abis, symbols)
            .expect("a pointer-indirect memory return call lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(machine::x86_call_passes_destination_and_reads_memory(
                &text, false
            ));
        } else if triple == X86_64_WINDOWS {
            assert!(machine::x86_call_passes_destination_and_reads_memory(
                &text, true
            ));
        } else {
            assert!(machine::aarch64_call_passes_destination_and_reads_memory(
                &text
            ));
        }
    }
}

fn check_over_aligned_indirect_memory_return_call_lowers() {
    for triple in OBJECT_TRIPLES {
        let (code, constants, abis, symbols) = over_aligned_indirect_memory_return_call_instance();
        let record = compile(triple, code, constants, abis, symbols)
            .expect("an over-aligned indirect memory return call lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(machine::x86_overaligned_return_call_aligns_memory(&text));
        }
    }
}

#[test]
fn indirect_memory_return_callee_lowers() {
    check_indirect_memory_return_callee_lowers();
}

#[test]
fn indirect_memory_return_call_lowers() {
    check_indirect_memory_return_call_lowers();
}

#[test]
fn over_aligned_indirect_memory_return_call_lowers() {
    check_over_aligned_indirect_memory_return_call_lowers();
}
