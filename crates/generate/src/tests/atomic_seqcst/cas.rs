mod constant;
mod counterexamples;
mod harness;
mod oracle;
mod pointer_refusal;
mod refusal;
mod weak;

#[test]
fn exact_cas_widths_match_object_oracles() {
    oracle::check_exact_cas_widths_match_object_oracles();
}

#[test]
fn exact_signed_cas_widths_match_object_oracles() {
    oracle::check_exact_signed_cas_widths_match_object_oracles();
}

#[test]
fn exact_pointer_cas_matches_object_oracles() {
    oracle::check_exact_pointer_cas_matches_object_oracles();
}

#[test]
fn weak_cas_uses_the_strong_refinement() {
    weak::check_weak_cas();
}

#[test]
fn non_exact_cas_orderings_are_typed_refusals() {
    refusal::check_non_exact_cas_orderings_are_typed_refusals();
}

#[test]
fn malformed_cas_shapes_are_typed_refusals() {
    refusal::check_malformed_cas_shapes_are_typed_refusals();
}

#[test]
fn malformed_pointer_cas_shapes_are_typed_refusals() {
    pointer_refusal::check_malformed_pointer_cas_shapes_are_typed_refusals();
}

#[test]
fn constant_cas_allocations_are_checked() {
    constant::check_constant_cas_allocations_are_checked();
}

#[test]
fn nonallocation_constant_cas_addresses_are_checked() {
    constant::check_nonallocation_constant_cas_addresses_are_checked();
}

#[test]
fn unsupported_cas_types_are_typed_refusals() {
    refusal::check_unsupported_cas_types_are_typed_refusals();
}

#[test]
fn unwinding_cas_is_a_typed_refusal() {
    refusal::check_unwinding_cas_is_a_typed_refusal();
}

#[test]
fn cas_object_matcher_counterexamples_are_rejected() {
    oracle::check_cas_object_matcher_counterexamples_are_rejected();
}
