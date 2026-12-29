use instance::layout::{Layout, LayoutId, Variants};
use instance::mir::BlockId;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use receipt::capability::capability_for_generate_construct;

use super::fixture::{Fixture, POINTER, UNIT, abi, block, layouts, place};
use super::{generate, options};

fn require_refusal(name: &str, argument: Layout) {
    let id = LayoutId(u32::try_from(layouts().0.len()).unwrap());
    let call = TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: name.to_owned(),
            type_args: vec![id],
            const_args: Vec::new(),
        },
        args: Vec::new(),
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    };
    let (mut raw, pin) = Fixture {
        symbol: "assert_validity",
        abis: vec![abi(&[], UNIT, false)],
        locals: vec![UNIT],
        blocks: vec![
            block(Vec::new(), call),
            block(Vec::new(), TerminatorKind::Return),
        ],
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
    }
    .raw();
    raw.body.layouts.0.push(argument);
    let (body, abis) = verify(raw, &pin).expect("the assertion verifies");
    assert_eq!(
        generate(body, abis, options()).err(),
        Some(capability_for_generate_construct("unknown")),
        "{name} must not fall through without proving the assertion"
    );
}

fn check_uninhabited() {
    let mut empty = layouts().get(UNIT).unwrap().clone();
    empty.variants = Variants::Empty;
    require_refusal("assert_inhabited", empty);
}

#[test]
fn an_uninhabited_type_cannot_pass_its_assertion() {
    check_uninhabited();
}

#[test]
fn a_pointer_layout_does_not_prove_zero_is_valid() {
    require_refusal("assert_zero_valid", layouts().get(POINTER).unwrap().clone());
}
