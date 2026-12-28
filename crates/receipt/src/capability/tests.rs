use super::{
    Capability, CapabilityMiss, GENERATE_ARCH_FEATURES, GENERATE_CAPABILITY_NAMES,
    GENERATE_CONSTRUCT_CAPABILITIES, Owner, Uses, capability_for_generate_construct,
    generate_arch_capability, generate_debug_vars_capability, generate_named_capability,
};
use std::path::PathBuf;

use crate::canonical;
use crate::digest::Digest;
use crate::grant::Binding;
use crate::keys::{Pin, UnitKey};

#[test]
fn rejects_unknown_owners_and_empty_names() {
    check_rejects_unknown_owners_and_empty_names();
}

fn check_rejects_unknown_owners_and_empty_names() {
    for text in ["fmt.style", ".style", "lint.", "lint", ""] {
        assert!(text.parse::<Capability>().is_err(), "{text}");
    }
}

#[test]
fn splits_at_the_first_dot_and_orders_by_bytes() {
    check_splits_at_the_first_dot_and_orders_by_bytes();
}

fn check_splits_at_the_first_dot_and_orders_by_bytes() {
    let dotted: Capability = "lint.a.b".parse().unwrap();
    assert_eq!((dotted.owner(), dotted.name()), (Owner::Lint, "a.b"));
    let mut names: Vec<&str> = Owner::ALL.iter().map(|owner| owner.name()).collect();
    let listed = names.clone();
    names.sort_unstable();
    assert_eq!(names, listed);
}

fn binding(name: &str) -> Binding {
    Binding::new(
        Pin::new(Digest::of(name.as_bytes())),
        "x86_64-unknown-linux-gnu".to_owned(),
        Digest::of(name.as_bytes()),
        Digest::of(name.as_bytes()),
        name.to_owned(),
        1,
    )
}

fn used_grant(capability: &str, binding_name: &str) -> (Capability, Binding) {
    (capability.parse().unwrap(), binding(binding_name))
}

#[test]
fn keeps_two_bindings_of_one_capability() {
    check_keeps_two_bindings_of_one_capability();
}

fn check_keeps_two_bindings_of_one_capability() {
    let capability: Capability = "lint.style".parse().unwrap();
    let uses = Uses::new(vec![
        (capability.clone(), binding("b")),
        (capability.clone(), binding("a")),
        (capability.clone(), binding("a")),
    ]);
    assert_eq!(uses.as_slice().len(), 2);
    assert_eq!(uses.as_slice()[0].0, capability);
    assert_eq!(uses.as_slice()[1].0, capability);
    assert_ne!(uses.as_slice()[0].1, uses.as_slice()[1].1);
    assert_ne!(uses.as_slice()[0], uses.as_slice()[1]);
}

fn used_grant_json(used: &(Capability, Binding)) -> String {
    let binding_bytes = canonical::to_vec(&used.1).unwrap();
    let binding_text = std::str::from_utf8(&binding_bytes).unwrap();
    format!(r#"["{}",{binding_text}]"#, String::from(used.0.clone()))
}

#[test]
fn canonical_uses_must_be_strictly_increasing() {
    check_canonical_uses_must_be_strictly_increasing();
}

fn check_canonical_uses_must_be_strictly_increasing() {
    let mut sorted = vec![used_grant("lint.style", "b"), used_grant("lint.style", "a")];
    sorted.sort_unstable_by(super::cmp_used);
    let first = used_grant_json(&sorted[0]);
    let second = used_grant_json(&sorted[1]);

    let sorted_json = format!("[{first},{second}]");
    let uses: Uses = canonical::from_slice(sorted_json.as_bytes()).unwrap();
    assert_eq!(uses.as_slice(), sorted.as_slice());

    let swapped_json = format!("[{second},{first}]");
    assert!(canonical::from_slice::<Uses>(swapped_json.as_bytes()).is_err());

    let duplicate_json = format!("[{first},{first}]");
    assert!(canonical::from_slice::<Uses>(duplicate_json.as_bytes()).is_err());
}

#[test]
fn capability_miss_sorts_and_deduplicates_sources() {
    check_capability_miss_sorts_and_deduplicates_sources();
}

fn check_capability_miss_sorts_and_deduplicates_sources() {
    let unit_key = UnitKey::new(Digest::of(b"unit"));
    let capability: Capability = "generate.core".parse().unwrap();
    let first = (PathBuf::from("b.rs"), Digest::of(b"b"));
    let second = (PathBuf::from("a.rs"), Digest::of(b"a"));
    let miss = CapabilityMiss::new(
        unit_key,
        capability.clone(),
        vec![first.clone(), second.clone(), first],
    );
    assert_eq!(miss.unit_key(), unit_key);
    assert_eq!(miss.capability(), &capability);
    assert_eq!(
        miss.sources(),
        &[second, (PathBuf::from("b.rs"), Digest::of(b"b"))]
    );
}

#[test]
fn capability_miss_rejects_unsorted_sources() {
    check_capability_miss_rejects_unsorted_sources();
}

fn check_capability_miss_rejects_unsorted_sources() {
    let unit_key = UnitKey::new(Digest::of(b"unit"));
    let capability: Capability = "generate.core".parse().unwrap();
    let first = (PathBuf::from("a.rs"), Digest::of(b"a"));
    let second = (PathBuf::from("b.rs"), Digest::of(b"b"));
    let miss = CapabilityMiss::new(unit_key, capability, vec![first.clone(), second.clone()]);
    let bytes = crate::canonical::to_vec(&miss).unwrap();
    assert_eq!(
        canonical::from_slice::<CapabilityMiss>(&bytes).unwrap(),
        miss
    );

    let a_source = format!(r#"["a.rs","{}"]"#, Digest::of(b"a").to_hex());
    let b_source = format!(r#"["b.rs","{}"]"#, Digest::of(b"b").to_hex());
    let unit_key_hex = Digest::of(b"unit").to_hex();
    let swapped = format!(
        r#"{{"unit_key":"{unit_key_hex}","capability":"generate.core","sources":[{b_source},{a_source}]}}"#
    );
    assert!(canonical::from_slice::<CapabilityMiss>(swapped.as_bytes()).is_err());
    let duplicate = format!(
        r#"{{"unit_key":"{unit_key_hex}","capability":"generate.core","sources":[{a_source},{a_source}]}}"#
    );
    assert!(canonical::from_slice::<CapabilityMiss>(duplicate.as_bytes()).is_err());
}

#[test]
fn generate_table_is_total_and_known() {
    check_generate_table_is_total_and_known();
}

fn check_generate_table_is_total_and_known() {
    for (construct, name) in GENERATE_CONSTRUCT_CAPABILITIES {
        let capability = capability_for_generate_construct(construct);
        assert_eq!(capability.owner(), Owner::Generate, "{construct}");
        assert_eq!(capability.name(), *name, "{construct}");
        assert!(is_known_name(name), "{construct}");
    }
    assert_eq!(
        capability_for_generate_construct("no-such-construct").name(),
        "unknown"
    );
    assert_eq!(generate_named_capability("core").name(), "core");
    assert_eq!(generate_named_capability("debug-full").name(), "unknown");
    assert_eq!(generate_named_capability("").name(), "unknown");
    assert_eq!(generate_arch_capability("sse2").name(), "arch-sse2");
    assert_eq!(generate_arch_capability("amx-tile").name(), "arch-amx-tile");
    assert_eq!(generate_arch_capability("movbe").name(), "unknown");
    assert_eq!(generate_arch_capability("kl").name(), "arch-kl");
    check_generate_names_known();
}

fn check_generate_names_known() {
    assert_eq!(generate_debug_vars_capability("0").name(), "debug-vars");
    assert_eq!(
        generate_debug_vars_capability("s").name(),
        "debug-vars-optimized"
    );
    assert!(GENERATE_ARCH_FEATURES.contains(&"sse4.1"));
    assert_eq!(GENERATE_ARCH_FEATURES.len(), 67);
    assert_eq!(GENERATE_CAPABILITY_NAMES.len(), 15);
}

fn is_known_name(name: &str) -> bool {
    GENERATE_CAPABILITY_NAMES.contains(&name)
        || name
            .strip_prefix("arch-")
            .is_some_and(|feature| GENERATE_ARCH_FEATURES.contains(&feature))
}
