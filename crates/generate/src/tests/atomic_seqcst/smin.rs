use super::minmax::MinMax;

#[test]
fn exact_smin_widths_match_object_oracles() {
    super::minmax::check_exact_widths_match_object_oracles(MinMax::SignedMin);
}

#[test]
fn non_exact_smin_orderings_and_types_are_typed_refusals() {
    super::integer::check_non_exact_orderings_and_types_are_typed_refusals_with_layout(
        MinMax::SignedMin.intrinsic(),
        super::I64,
    );
}

#[test]
fn malformed_smin_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals_with_layout(
        MinMax::SignedMin.intrinsic(),
        super::I64,
    );
}

#[test]
fn unsigned_smin_type_is_a_typed_refusal() {
    super::minmax::check_unsigned_type_is_a_typed_refusal(MinMax::SignedMin);
}
