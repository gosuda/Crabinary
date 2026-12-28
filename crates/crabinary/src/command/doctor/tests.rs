use std::collections::BTreeMap;

use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{Binding, ExpectedBindings, Grant, GrantTable};
use receipt::keys::Pin;

use super::{grant_lines, jq_is_recent};

fn check_each_row_has_its_state() {
    let pin = Pin::new(Digest::of(b"pin"));
    let binding = |pin| {
        Binding::new(
            pin,
            "x86_64-unknown-linux-gnu".to_owned(),
            Digest::of(b"c"),
            Digest::of(b"p"),
            "1".to_owned(),
            0,
        )
    };
    let capability = |text: &str| text.parse::<Capability>().unwrap();
    let rows = BTreeMap::from([
        (capability("format.style"), binding(pin)),
        (capability("generate.core"), binding(pin)),
        (
            capability("syntax.items"),
            binding(Pin::new(Digest::of(b"other"))),
        ),
    ]);
    let expected = ExpectedBindings::new(rows.clone());
    let table = GrantTable::new(rows);
    let grants = Grant::parse(&table.to_vec().unwrap(), &pin, &expected).unwrap();

    let effective: Vec<Grant> = grants
        .iter()
        .filter(|grant| grant.capability() != &capability("generate.core"))
        .cloned()
        .collect();

    assert_eq!(
        grant_lines(&table, &grants, &effective),
        "grant format.style@x86_64-unknown-linux-gnu: granted\ngrant generate.core@x86_64-unknown-linux-gnu: revoked\ngrant syntax.items@x86_64-unknown-linux-gnu: unbound\n"
    );
}

#[test]
fn each_row_has_its_state() {
    check_each_row_has_its_state();
}

fn check_jq_must_be_a_complete_version_of_1_8_2_or_later() {
    for line in ["jq-1.8.2", "jq-1.10.0", "jq-2.0.0"] {
        assert!(jq_is_recent(line), "{line}");
    }
    for line in [
        "jq-1.8.1",
        "jq-1.8",
        "jq-1.8.2.1",
        "jq-1.8.2-rc1",
        "jq-+1.8.2",
        "1.8.2",
    ] {
        assert!(!jq_is_recent(line), "{line}");
    }
}

#[test]
fn jq_must_be_a_complete_version_of_1_8_2_or_later() {
    check_jq_must_be_a_complete_version_of_1_8_2_or_later();
}
