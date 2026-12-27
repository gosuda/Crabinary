use instance::body::{SymbolId, SymbolKind};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant, RelocTarget,
};

use super::super::*;
use super::harness;

fn constant_value_address_raw(mut raw: RawInstance, value: ConstValue) -> RawInstance {
    raw.body.constants.push(Constant {
        layout: harness::PTR_PTR,
        value,
    });
    let TerminatorKind::Call { args, .. } = harness::mutate_cas_call(&mut raw) else {
        panic!("the cas test terminator is a call")
    };
    args[0] = Operand::Constant(ConstId(0));
    raw
}

fn constant_address_raw(
    triple: &str,
    len: usize,
    align: u64,
    mutable: bool,
    addend: i64,
) -> RawInstance {
    let mut raw = harness::exact_pointer_raw(triple);
    raw.body.allocations.push(Allocation {
        bytes: vec![0; len],
        align,
        mutable,
        relocations: Vec::new(),
    });
    constant_value_address_raw(
        raw,
        ConstValue::Scalar(ConstScalar::Pointer {
            target: RelocTarget::Alloc(AllocId(0)),
            addend,
        }),
    )
}

fn integer_constant_address_raw(triple: &str) -> RawInstance {
    constant_value_address_raw(
        harness::exact_pointer_raw(triple),
        ConstValue::Scalar(ConstScalar::Int(0x1000)),
    )
}

fn symbol_constant_address_raw(triple: &str) -> RawInstance {
    let mut raw = harness::exact_pointer_raw(triple);
    raw.body.symbols.push(Symbol {
        name: "atomic_data".to_owned(),
        kind: SymbolKind::Data,
        weak: false,
    });
    constant_value_address_raw(
        raw,
        ConstValue::Scalar(ConstScalar::Pointer {
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }),
    )
}

fn zero_sized_constant_address_raw(triple: &str) -> RawInstance {
    constant_value_address_raw(harness::exact_pointer_raw(triple), ConstValue::ZeroSized)
}

fn generate_checked(
    raw: RawInstance,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("constant CAS input verifies");
    generate(body, abis, options())
}

fn check_constant_object(bytes: &[u8], len: usize, align: u64) {
    let object = object::File::parse(bytes).expect("the constant CAS object parses");
    let data: Vec<_> = object
        .sections()
        .filter(|section| section.kind() == object::SectionKind::Data)
        .collect();
    assert_eq!(
        data.len(),
        1,
        "the constant CAS allocation has one data section"
    );
    assert_eq!(data[0].align(), align);
    assert_eq!(data[0].size(), len as u64);
}

pub(super) fn check_nonallocation_constant_cas_addresses_are_checked() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        for (index, raw) in [
            integer_constant_address_raw(triple),
            symbol_constant_address_raw(triple),
            zero_sized_constant_address_raw(triple),
        ]
        .into_iter()
        .enumerate()
        {
            let error = generate_checked(raw)
                .expect_err("a non-allocation constant CAS address is refused");
            assert_eq!(
                error.name(),
                "atomics",
                "non-allocation constant case {index}"
            );
        }
    }
}

pub(super) fn check_constant_cas_allocations_are_checked() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        for (len, align, mutable, addend) in [
            (8, 8, true, 0),
            (16, 8, true, 8),
            (8, 16, true, 0),
            (8, 4096, true, 0),
        ] {
            let bytes = generate_checked(constant_address_raw(triple, len, align, mutable, addend))
                .expect("a writable in-bounds aligned constant CAS allocation lowers")
                .emit()
                .expect("a valid constant CAS allocation emits an object");
            check_constant_object(&bytes, len, align);
        }
        for (index, (len, align, mutable, addend)) in [
            (1, 8, true, 0),
            (16, 8, true, 1),
            (8, 8, false, 0),
            (8, 4, true, 0),
            (8, 24, true, 0),
            (8, 8192, true, 0),
            (8, 8, true, 8),
            (16, 8, true, -8),
        ]
        .into_iter()
        .enumerate()
        {
            let error = generate_checked(constant_address_raw(triple, len, align, mutable, addend))
                .expect_err("an invalid constant CAS allocation is refused");
            assert_eq!(error.name(), "atomics", "constant allocation case {index}");
        }
    }
}
