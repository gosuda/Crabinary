use cranelift_codegen::ir::types;
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};

use super::cast_abi::{U64, cast_arg, padded_word_layouts};
use crate::abi::Passing;

fn scalar_arg() -> ArgAbi {
    ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    }
}

fn check_trailing_padded_uniform_word_pressure_lowers() {
    let scalar = scalar_arg();
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: (0..7)
            .map(|_| scalar.clone())
            .chain([cast_arg(16), scalar.clone()])
            .collect(),
        ret: scalar_arg(),
        variadic: false,
        fixed_count: 9,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let lowered = crate::abi::lower(
        &abi,
        &padded_word_layouts(),
        CallConv::SystemV,
        &super::AARCH64_LINUX
            .parse()
            .expect("the AArch64 triple parses"),
    )
    .expect("the trailing-padded pressure ABI lowers");
    let params = lowered
        .signature
        .params
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    assert_eq!(params.len(), 11);
    assert!(params.iter().all(|ty| *ty == types::I64));
    let Passing::Cast(plan) = lowered.args[7] else {
        panic!("the pressure argument is not a cast")
    };
    assert_eq!(plan.register_padding(), 1);
    assert_eq!(plan.piece_count(), 2);
}

#[test]
fn trailing_padded_uniform_word_pressure_lowers() {
    check_trailing_padded_uniform_word_pressure_lowers();
}
