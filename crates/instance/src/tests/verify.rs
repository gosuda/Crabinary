//! Each verifier rule rejects one seeded body (S1 task 9).

use super::seed;
use crate::body::{BodyKind, Code};
use crate::constant::{AllocId, ConstId, ConstScalar, ConstValue, RelocTarget};
use crate::layout::LayoutId;
use crate::mir::{BlockId, Operand, Rvalue};
use crate::record::{DecodeError, RawInstance, decode};
use crate::terminator::TerminatorKind;
use crate::verify::{Unresolved, VerifyError, verify};

fn verdict(raw: RawInstance) -> Option<VerifyError> {
    verify(raw, &seed::pin()).err()
}

fn code_of(raw: &mut RawInstance) -> &mut Code {
    let BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the seed is a function");
    };
    code
}

/// The seed with `value` written to local 2 before the call.
fn with_assign(local: u32, value: Rvalue) -> RawInstance {
    let mut raw = seed::raw();
    code_of(&mut raw).blocks[0]
        .statements
        .push(seed::assign(local, value));
    raw
}

fn check_seed_verifies() {
    let raw = seed::raw();
    let (body, abis) = verify(raw.clone(), &seed::pin()).expect("the seed verifies");
    assert_eq!((body.body(), &abis), (&raw.body, &raw.abis));
}

fn check_unresolved_item() {
    let mut raw = seed::raw();
    let item = "a::N".to_owned();
    raw.body.constants[0].value = ConstValue::Unresolved { item: item.clone() };
    let expected = VerifyError::UnresolvedConstant(Unresolved::Item(item));
    assert_eq!(verdict(raw), Some(expected));
}

fn check_unknown_constant_operand() {
    let raw = with_assign(0, Rvalue::Use(Operand::Constant(ConstId(9))));
    let expected = VerifyError::UnresolvedConstant(Unresolved::Constant(ConstId(9)));
    assert_eq!(verdict(raw), Some(expected));
}

fn check_dangling_constant_pointer() {
    let mut raw = seed::raw();
    raw.body.constants[1].value = ConstValue::Scalar(ConstScalar::Pointer {
        target: RelocTarget::Alloc(AllocId(4)),
        addend: 0,
    });
    let expected = VerifyError::UnresolvedConstant(Unresolved::Allocation(AllocId(4)));
    assert_eq!(verdict(raw), Some(expected));
}

fn check_local_layout_outside_table() {
    let mut raw = seed::raw();
    code_of(&mut raw).locals[2] = LayoutId(99);
    assert_eq!(verdict(raw), Some(VerifyError::Layout(LayoutId(99))));
}

fn check_abi_layout_outside_table() {
    let mut raw = seed::raw();
    raw.abis.0[0].ret.layout = LayoutId(4);
    assert_eq!(verdict(raw), Some(VerifyError::Layout(LayoutId(4))));
}

fn check_call_argument_count() {
    let mut raw = seed::raw();
    let TerminatorKind::Call { args, .. } = &mut code_of(&mut raw).blocks[0].terminator.kind else {
        panic!("block 0 calls");
    };
    args.push(Operand::Constant(ConstId(0)));
    let expected = VerifyError::ArgumentCount {
        expected: 1,
        found: 2,
    };
    assert_eq!(verdict(raw), Some(expected));
}

fn check_signature_argument_count() {
    let mut raw = seed::raw();
    code_of(&mut raw).arg_count = 0;
    let expected = VerifyError::ArgumentCount {
        expected: 1,
        found: 0,
    };
    assert_eq!(verdict(raw), Some(expected));
}

fn check_assignment_type_mismatch() {
    let raw = with_assign(0, Rvalue::Use(Operand::Copy(seed::place(3))));
    let expected = VerifyError::TypeMismatch {
        destination: seed::U32,
    };
    assert_eq!(verdict(raw), Some(expected));
}

fn check_address_type_mismatch() {
    let raw = with_assign(3, Rvalue::AddressOf(seed::place(2)));
    let expected = VerifyError::TypeMismatch {
        destination: seed::PTR,
    };
    assert_eq!(verdict(raw), Some(expected));
}

fn check_missing_jump_target() {
    let mut raw = seed::raw();
    code_of(&mut raw).blocks[1].terminator.kind = TerminatorKind::Goto(BlockId(7));
    assert_eq!(verdict(raw), Some(VerifyError::Block(BlockId(7))));
}

fn check_missing_cleanup_block() {
    let mut raw = seed::raw();
    code_of(&mut raw).blocks.pop();
    assert_eq!(verdict(raw), Some(VerifyError::Block(BlockId(2))));
}

fn check_other_pin() {
    let raw = seed::raw();
    let other = receipt::keys::Pin::new(receipt::digest::Digest::of(b"other"));
    assert_eq!(verify(raw, &other).err(), Some(VerifyError::Pin));
}

fn check_decode_verifies() {
    let mut raw = seed::raw();
    code_of(&mut raw).blocks[1].terminator.kind = TerminatorKind::Goto(BlockId(7));
    let expected = DecodeError::Verify(VerifyError::Block(BlockId(7)));
    assert_eq!(decode(&raw.encode(), &seed::pin()).err(), Some(expected));
}

#[test]
fn seed_verifies() {
    check_seed_verifies();
}

#[test]
fn rejects_unresolved_item() {
    check_unresolved_item();
}

#[test]
fn rejects_unknown_constant_operand() {
    check_unknown_constant_operand();
}

#[test]
fn rejects_dangling_constant_pointer() {
    check_dangling_constant_pointer();
}

#[test]
fn rejects_local_layout_outside_table() {
    check_local_layout_outside_table();
}

#[test]
fn rejects_abi_layout_outside_table() {
    check_abi_layout_outside_table();
}

#[test]
fn rejects_call_argument_count() {
    check_call_argument_count();
}

#[test]
fn rejects_signature_argument_count() {
    check_signature_argument_count();
}

#[test]
fn rejects_assignment_type_mismatch() {
    check_assignment_type_mismatch();
}

#[test]
fn rejects_address_type_mismatch() {
    check_address_type_mismatch();
}

#[test]
fn rejects_missing_jump_target() {
    check_missing_jump_target();
}

#[test]
fn rejects_missing_cleanup_block() {
    check_missing_cleanup_block();
}

#[test]
fn rejects_other_pin() {
    check_other_pin();
}

#[test]
fn decode_verifies() {
    check_decode_verifies();
}
