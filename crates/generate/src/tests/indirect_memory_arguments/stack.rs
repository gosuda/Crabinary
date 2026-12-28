//! Fixed-stack indirect memory argument tests for x86-64 System V.

use cranelift_codegen::ir::{ArgumentPurpose, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind};
use instance::layout::{Fields, LayoutId};

use crate::{CodeRecord, RelocKind, SymbolLinkage};

use super::{
    AARCH64_LINUX, BIG, BIG32, U64, X86_64_LINUX, compile,
    forward_indirect_memory_call_instance_for, indirect_memory_argument_instance, layouts,
    text_section,
};

const X86_64_MACOS: &str = "x86_64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const X86_64_IOS_SIM: &str = "x86_64-apple-ios";

fn stack_mode() -> PassMode {
    PassMode::Indirect {
        stack_align: Some(8),
        unsized_meta: false,
    }
}

fn stack_arg(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: stack_mode(),
    }
}

fn stack_abi(layout: LayoutId) -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: vec![stack_arg(layout)],
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn lower_stack_abi(
    triple: &str,
    conv: CallConv,
) -> crate::lower::Lowered<crate::abi::CallSignature> {
    crate::abi::lower(
        &stack_abi(BIG),
        &layouts(),
        conv,
        &triple.parse().expect("the triple parses"),
    )
}

fn check_x86_fixed_stack_indirect_abi_uses_a_struct_argument() {
    let lowered = crate::abi::lower(
        &stack_abi(BIG),
        &layouts(),
        CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    )
    .expect("the fixed-stack indirect argument has an ABI lowering");
    assert_eq!(lowered.signature.params.len(), 1);
    assert_eq!(lowered.signature.params[0].value_type, types::I64);
    assert_eq!(
        lowered.signature.params[0].purpose,
        ArgumentPurpose::StructArgument(32)
    );
    assert_eq!(lowered.signature.returns.len(), 0);
}

fn check_x86_fixed_stack_indirect_objects_lower() {
    for triple in [X86_64_LINUX, X86_64_MACOS, X86_64_IOS_SIM] {
        let (code, constants, mut abis) = indirect_memory_argument_instance();
        abis[0].args[0].mode = stack_mode();
        let record = compile(triple, code, constants, abis, Vec::new()).unwrap_or_else(|_| {
            panic!("a fixed-stack indirect object fails to lower for {triple}")
        });
        let bytes = super::super::object_bytes(&record);
        object::File::parse(bytes.as_slice()).expect("the fixed-stack object parses");
        if triple == X86_64_LINUX {
            check_callee_uses_incoming_stack_memory(&text_section(&record));
        }
    }
}

fn check_x86_fixed_stack_forwarding_copies_through_stack_memory() {
    for triple in [X86_64_LINUX, X86_64_MACOS, X86_64_IOS_SIM] {
        let (code, constants, mut abis, symbols) = forward_indirect_memory_call_instance_for(BIG);
        abis[0].args[0].mode = stack_mode();
        abis[1].args[0].mode = stack_mode();
        let record = compile(triple, code, constants, abis, symbols)
            .expect("a fixed-stack indirect forwarding call lowers");
        let bytes = super::super::object_bytes(&record);
        object::File::parse(bytes.as_slice()).expect("the forwarding object parses");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            check_caller_copies_the_exact_size_to_the_outgoing_stack(&record, &text);
        }
    }
}

fn two_word_cast_mode() -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: CastTarget {
            prefix: Vec::new(),
            rest_offset: None,
            rest: Reg {
                kind: RegKind::Integer,
                size: 8,
            },
            rest_size: 16,
            rest_consecutive: false,
        },
    }
}

fn check_fixed_stack_arguments_do_not_consume_integer_registers() {
    let mut pressure_layouts = layouts();
    let big = usize::try_from(BIG.0).expect("the layout index fits");
    pressure_layouts.0[big].size = 16;
    pressure_layouts.0[big].fields = Fields::Array {
        element: U64,
        stride: 8,
        count: 2,
    };
    let mut args = (0..4)
        .map(|_| ArgAbi {
            layout: U64,
            mode: PassMode::Direct(Extension::None),
        })
        .collect::<Vec<_>>();
    args.push(stack_arg(BIG));
    args.push(ArgAbi {
        layout: BIG,
        mode: two_word_cast_mode(),
    });
    let abi = AbiRecord {
        convention: Convention::Rust,
        args,
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 6,
        promoted: Vec::new(),
        can_unwind: false,
    };
    crate::abi::lower(
        &abi,
        &pressure_layouts,
        CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    )
    .expect("the fixed-stack argument leaves both remaining integer registers available");
}

fn check_unverified_fixed_stack_indirect_boundaries_are_typed_refusals() {
    assert!(
        lower_stack_abi(AARCH64_LINUX, CallConv::SystemV).is_err(),
        "a fixed-stack indirect argument lowers for AArch64"
    );
    assert!(
        lower_stack_abi(X86_64_WINDOWS, CallConv::WindowsFastcall).is_err(),
        "a fixed-stack indirect argument lowers through the Windows x64 ABI"
    );

    let mut windows_sysv = stack_abi(BIG);
    windows_sysv.convention = Convention::SysV64;
    assert!(
        crate::abi::lower(
            &windows_sysv,
            &layouts(),
            CallConv::WindowsFastcall,
            &X86_64_WINDOWS
                .parse()
                .expect("the Windows x86-64 triple parses"),
        )
        .is_err(),
        "a fixed-stack indirect argument lowers through SysV on Windows"
    );

    let mut win64 = stack_abi(BIG);
    win64.convention = Convention::Win64;
    assert!(
        crate::abi::lower(
            &win64,
            &layouts(),
            CallConv::WindowsFastcall,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        )
        .is_err(),
        "a fixed-stack indirect argument lowers through win64"
    );

    for (layout, stack_align, label) in [
        (BIG32, Some(32), "an over-aligned fixed-stack argument"),
        (BIG, Some(4), "an under-aligned fixed-stack argument"),
        (BIG, Some(16), "a mismatched-alignment fixed-stack argument"),
    ] {
        let mut abi = stack_abi(layout);
        abi.args[0].mode = PassMode::Indirect {
            stack_align,
            unsized_meta: false,
        };
        assert!(
            crate::abi::lower(
                &abi,
                &layouts(),
                CallConv::SystemV,
                &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
            )
            .is_err(),
            "{label} lowers"
        );
    }
}

fn subsequence_index(text: &[u8], needle: &[u8]) -> Option<usize> {
    text.windows(needle.len())
        .position(|window| window == needle)
}

fn check_callee_uses_incoming_stack_memory(text: &[u8]) {
    let incoming = subsequence_index(text, &[0x48, 0x8d, 0x4d, 0x10])
        .expect("the callee computes the first incoming stack argument address");
    let load = subsequence_index(text, &[0x48, 0x8b, 0x01])
        .expect("the callee reads through the incoming stack argument memory");
    let write = subsequence_index(text, &[0x48, 0xc7, 0x01, 0x2a, 0, 0, 0])
        .expect("the callee writes through the incoming stack argument memory");
    assert!(incoming < load);
    assert!(load < write);
}

fn check_memcpy_relocation(record: &CodeRecord, text: &[u8]) {
    let relocations = record
        .relocations()
        .iter()
        .filter(|relocation| {
            let symbol = &record.symbols()[relocation.symbol];
            symbol.name == "memcpy"
        })
        .collect::<Vec<_>>();
    assert_eq!(relocations.len(), 1);
    let relocation = relocations[0];
    assert_eq!(relocation.section, 0);
    assert_eq!(relocation.kind, RelocKind::GotPcRel4);
    assert_eq!(relocation.addend, -4);
    let symbol = &record.symbols()[relocation.symbol];
    assert_eq!(symbol.linkage, SymbolLinkage::Import);
    let offset = usize::try_from(relocation.offset).expect("the relocation offset fits");
    assert_eq!(&text[offset - 3..offset], &[0x48, 0x8b, 0x05]);
    assert_eq!(&text[offset + 4..offset + 6], &[0xff, 0xd0]);
}

fn check_caller_copies_the_exact_size_to_the_outgoing_stack(record: &CodeRecord, text: &[u8]) {
    let destination = subsequence_index(text, &[0x48, 0x8d, 0x3c, 0x24])
        .expect("the caller uses the outgoing stack argument area as memcpy destination");
    let size = subsequence_index(text, &[0xba, 0x20, 0, 0, 0])
        .expect("the caller copies exactly 32 bytes");
    assert!(destination < size);
    check_memcpy_relocation(record, text);
}

#[test]
fn x86_fixed_stack_indirect_abi_uses_a_struct_argument() {
    check_x86_fixed_stack_indirect_abi_uses_a_struct_argument();
}

#[test]
fn x86_fixed_stack_indirect_objects_lower() {
    check_x86_fixed_stack_indirect_objects_lower();
}

#[test]
fn x86_fixed_stack_forwarding_copies_through_stack_memory() {
    check_x86_fixed_stack_forwarding_copies_through_stack_memory();
}

#[test]
fn fixed_stack_arguments_do_not_consume_integer_registers() {
    check_fixed_stack_arguments_do_not_consume_integer_registers();
}

#[test]
fn unverified_fixed_stack_indirect_boundaries_are_typed_refusals() {
    check_unverified_fixed_stack_indirect_boundaries_are_typed_refusals();
}
