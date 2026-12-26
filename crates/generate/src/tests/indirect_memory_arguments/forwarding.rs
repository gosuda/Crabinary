//! Forwarding edge cases for pointer-indirect memory arguments.

use super::{
    AARCH64_LINUX, BIG32, X86_64_LINUX, compile, forward_indirect_memory_call_instance_for,
    text_section,
};

fn check_overaligned_indirect_memory_call_lowers() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let (code, constants, abis, symbols) = forward_indirect_memory_call_instance_for(BIG32);
        let record = compile(triple, code, constants, abis, symbols)
            .expect("an over-aligned pointer-indirect memory call lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(super::x86::aligns_indirect_temporary_to_32(&text));
        }
    }
}

#[test]
fn overaligned_indirect_memory_call_lowers() {
    check_overaligned_indirect_memory_call_lowers();
}
