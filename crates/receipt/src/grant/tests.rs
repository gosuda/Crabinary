mod forge;

use std::collections::BTreeMap;

use super::{Binding, ExpectedBindings, Grant, GrantParseError, GrantTable};
use crate::capability::Capability;
use crate::digest::Digest;
use crate::keys::Pin;

fn pin(seed: &str) -> Pin {
    Pin::new(Digest::of(seed.as_bytes()))
}

fn binding(pin: Pin, epoch: u64) -> Binding {
    binding_for(pin, "x86_64-unknown-linux-gnu", epoch)
}

fn binding_for(pin: Pin, target: &str, epoch: u64) -> Binding {
    Binding::new(
        pin,
        target.to_owned(),
        Digest::of(b"corpus"),
        Digest::of(b"population"),
        "0.1.0".to_owned(),
        epoch,
    )
}

fn rows(names: &[&str], binding: &Binding) -> BTreeMap<Capability, Binding> {
    names
        .iter()
        .map(|name| (name.parse().unwrap(), binding.clone()))
        .collect()
}

fn count(table: &[u8], expected: BTreeMap<Capability, Binding>) -> usize {
    let expected = ExpectedBindings::new(expected);
    Grant::parse(table, &pin("here"), &expected).unwrap().len()
}

fn check_other_pin() {
    let other = binding(pin("there"), 1);
    let rows = rows(&["generate.core"], &other);
    let table = GrantTable::new(rows.clone()).to_vec().unwrap();
    assert_eq!(count(&table, rows), 0);
}

fn check_missing_value() {
    let binding = binding(pin("here"), 1);
    let table = GrantTable::new(rows(&["generate.core"], &binding));
    let text = String::from_utf8(table.to_vec().unwrap()).unwrap();
    let population = format!(r#","population":"{}""#, Digest::of(b"population").to_hex());
    let lacking = text.replace(&population, "");
    assert_ne!(lacking, text);
    let parsed = Grant::parse(
        lacking.as_bytes(),
        &pin("here"),
        &ExpectedBindings::default(),
    );
    assert!(matches!(parsed, Err(GrantParseError::Table(_))));
}

fn check_tool_owners() {
    let binding = binding(pin("here"), 1);
    let names = ["doc.doctests", "format.style", "lint.while_true"];
    let rows = rows(&names, &binding);
    let table = GrantTable::new(rows.clone()).to_vec().unwrap();
    let expected = ExpectedBindings::new(rows.clone());
    let grants = Grant::parse(&table, &pin("here"), &expected).unwrap();
    assert_eq!(grants.len(), 3);
    let again: Vec<_> = grants
        .iter()
        .map(|grant| (grant.capability().clone(), grant.binding().clone()))
        .collect();
    assert_eq!(GrantTable::new(again).to_vec().unwrap(), table);
}

fn check_other_binding() {
    let shipped = rows(&["generate.core"], &binding(pin("here"), 1));
    let table = GrantTable::new(shipped).to_vec().unwrap();
    let next_epoch = rows(&["generate.core"], &binding(pin("here"), 2));
    assert_eq!(count(&table, next_epoch), 0);
    assert_eq!(count(&table, BTreeMap::new()), 0);
}

fn check_canonical_form() {
    assert_eq!(
        GrantTable::new(BTreeMap::new()).to_vec().unwrap(),
        br#"{"rows":[]}"#
    );
    let binding = binding(pin("here"), 1);
    let one = GrantTable::new(rows(&["generate.core"], &binding))
        .to_vec()
        .unwrap();
    let text = String::from_utf8(one).unwrap();
    let row = &text[r#"{"rows":["#.len()..text.len() - 2];
    let twice = format!(r#"{{"rows":[{row},{row}]}}"#);
    let parsed = Grant::parse(twice.as_bytes(), &pin("here"), &ExpectedBindings::default());
    assert!(matches!(parsed, Err(GrantParseError::Order)));
}

fn check_targets_do_not_share_a_grant() {
    let pin = pin("here");
    let capability: Capability = "generate.core".parse().unwrap();
    let x86 = binding_for(pin, "x86_64-unknown-linux-gnu", 1);
    let arm = binding_for(pin, "aarch64-unknown-linux-gnu", 1);
    let rows = vec![
        (capability.clone(), x86.clone()),
        (capability.clone(), arm.clone()),
    ];
    let table = GrantTable::new(rows).to_vec().unwrap();
    let arm_only = ExpectedBindings::new(vec![(capability.clone(), arm.clone())]);
    assert_eq!(Grant::parse(&table, &pin, &arm_only).unwrap().len(), 1);
    let x86_only = ExpectedBindings::new(vec![(capability, x86)]);
    let grants = Grant::parse(&table, &pin, &x86_only).unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].binding().target(), "x86_64-unknown-linux-gnu");
}

fn check_table_orders_one_capability_by_target() {
    let pin = pin("here");
    let capability: Capability = "generate.core".parse().unwrap();
    let x86 = binding_for(pin, "x86_64-unknown-linux-gnu", 1);
    let arm = binding_for(pin, "aarch64-unknown-linux-gnu", 1);
    let table = GrantTable::new(vec![(capability.clone(), x86), (capability, arm)])
        .to_vec()
        .unwrap();
    let text = String::from_utf8(table).unwrap();
    let arm = text.find("aarch64-unknown-linux-gnu").unwrap();
    let x86 = text.find("x86_64-unknown-linux-gnu").unwrap();
    assert!(arm < x86);
}

#[test]
fn row_of_another_pin_gives_no_grant() {
    check_other_pin();
}

#[test]
fn row_without_a_value_does_not_parse() {
    check_missing_value();
}

#[test]
fn tool_owners_get_grants_and_rewrite_equal_bytes() {
    check_tool_owners();
}

#[test]
fn row_of_another_binding_gives_no_grant() {
    check_other_binding();
}

#[test]
fn empty_table_and_duplicate_rows() {
    check_canonical_form();
}

#[test]
fn grants_do_not_cross_compilation_targets() {
    check_targets_do_not_share_a_grant();
}

#[test]
fn rows_of_one_capability_are_ordered_by_target() {
    check_table_orders_one_capability_by_target();
}

#[test]
fn grant_literal_outside_receipt_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    forge::check_forged_grant()
}
