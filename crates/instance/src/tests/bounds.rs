mod arguments;
mod relocation;

use super::seed;
use crate::abi::{AbiId, Convention};
use crate::body::{BodyKind, StaticData};
use crate::constant::{AllocId, Relocation};
use crate::layout::Scalar;
use crate::record::RawInstance;
use crate::verify::{Unresolved, VerifyError, verify};

fn verify_unchanged(raw: RawInstance) -> Result<(), VerifyError> {
    let (body, abis) = verify(raw.clone(), &seed::pin())?;
    assert_eq!((body.into_body(), abis), (raw.body, raw.abis));
    Ok(())
}

fn check_relocation_bounds() {
    for (length, offset, fits) in [
        (0_u8, 0, false),
        (7, 0, false),
        (8, 0, true),
        (8, 1, false),
        (9, 1, true),
        (16, 0, true),
        (16, 8, true),
        (16, 9, false),
        (16, u64::MAX - 8, false),
        (16, u64::MAX - 7, false),
        (16, u64::MAX, false),
    ] {
        let mut raw = seed::raw();
        let memory = &mut raw.body.allocations[0];
        memory.bytes.resize(usize::from(length), 0);
        memory.relocations[0].offset = offset;
        let model = relocation::relocation_fits(offset, u64::from(length));
        assert_eq!(model, fits, "length={length} offset={offset}");
        let expected = model
            .then_some(())
            .ok_or(VerifyError::Relocation(AllocId(0)));
        assert_eq!(
            verify_unchanged(raw),
            expected,
            "length={length} offset={offset}"
        );
    }
}

fn check_relocation_index() {
    let mut raw = seed::raw();
    let mut second = raw.body.allocations[0].clone();
    let word = second.relocations[0];
    second.bytes.resize(24, 0);
    second
        .relocations
        .extend([8, 16].map(|offset| Relocation { offset, ..word }));
    raw.body.allocations.push(second);
    assert_eq!(verify_unchanged(raw.clone()), Ok(()));
    raw.body.allocations[1].bytes.pop();
    assert_eq!(
        verify_unchanged(raw),
        Err(VerifyError::Relocation(AllocId(1)))
    );
}

fn check_record(variadic: bool, fixed: u32, count: u8, promoted: u8) {
    let mut raw = seed::raw();
    let mut abi = raw.abis.0[0].clone();
    abi.convention = Convention::C;
    abi.variadic = variadic;
    abi.fixed_count = fixed;
    abi.args.resize(usize::from(count), abi.args[0].clone());
    let scalar = Scalar::Int {
        bits: 32,
        signed: false,
    };
    abi.promoted.resize(usize::from(promoted), Some(scalar));
    raw.abis.0.push(abi);

    let model = arguments::argument_counts_fit(
        variadic,
        u64::from(fixed),
        u64::from(count),
        u64::from(promoted),
    );
    let fits =
        u64::from(fixed) + u64::from(promoted) == u64::from(count) && (variadic || promoted == 0);
    let input = format_args!("variadic={variadic} fixed={fixed} count={count} promoted={promoted}");
    assert_eq!(model, fits, "{input}");
    let expected = model.then_some(()).ok_or(VerifyError::ArgumentCount {
        expected: usize::try_from(fixed).expect("the fixed count fits usize"),
        found: usize::from(count),
    });
    assert_eq!(verify_unchanged(raw), expected, "{input}");
}

fn check_lengths(variadic: bool, fixed: u32) {
    for count in 0..=3 {
        for promoted in 0..=3 {
            check_record(variadic, fixed, count, promoted);
        }
    }
}

fn check_argument_counts() {
    for variadic in [false, true] {
        for fixed in 0..=3 {
            check_lengths(variadic, fixed);
        }
    }
    check_record(true, u32::MAX, 0, 1);
}

fn check_empty_allocations() {
    let mut raw = seed::raw();
    raw.body.allocations[0].relocations.clear();
    raw.body.allocations[0].bytes.clear();
    assert_eq!(verify_unchanged(raw.clone()), Ok(()));

    raw.body.allocations.clear();
    let missing = VerifyError::UnresolvedConstant(Unresolved::Allocation(AllocId(0)));
    assert_eq!(verify_unchanged(raw.clone()), Err(missing));
    raw.body.constants.truncate(1);
    assert_eq!(verify_unchanged(raw), Ok(()));
}

fn check_empty_abis() {
    let mut raw = seed::raw();
    raw.abis.0.clear();
    assert_eq!(
        verify_unchanged(raw.clone()),
        Err(VerifyError::Abi(AbiId(0)))
    );
    raw.body.kind = BodyKind::Static(StaticData {
        alloc: AllocId(0),
        thread_local: false,
    });
    assert_eq!(verify_unchanged(raw), Ok(()));
}

#[test]
fn relocation_word_fits_in_the_allocation() {
    check_relocation_bounds();
}

#[test]
fn relocation_error_names_the_allocation() {
    check_relocation_index();
}

#[test]
fn fixed_and_promoted_arguments_cover_the_signature() {
    check_argument_counts();
}

#[test]
fn pointers_distinguish_empty_and_missing_allocations() {
    check_empty_allocations();
}

#[test]
fn a_static_can_have_an_empty_abi_table() {
    check_empty_abis();
}
