use super::minmax::MinMax;

#[test]
fn exact_umin_widths_match_object_oracles() {
    super::minmax::check_exact_widths_match_object_oracles(MinMax::UnsignedMin);
}

#[test]
fn non_exact_umin_orderings_and_types_are_typed_refusals() {
    super::integer::check_non_exact_orderings_and_types_are_typed_refusals(
        MinMax::UnsignedMin.intrinsic(),
    );
}

#[test]
fn malformed_umin_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals(MinMax::UnsignedMin.intrinsic());
}

#[test]
fn signed_umin_type_is_a_typed_refusal() {
    super::minmax::check_signed_type_is_a_typed_refusal(MinMax::UnsignedMin);
}
