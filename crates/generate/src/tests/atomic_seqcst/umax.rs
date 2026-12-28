use super::minmax::MinMax;

#[test]
fn exact_umax_widths_match_object_oracles() {
    super::minmax::check_exact_widths_match_object_oracles(MinMax::UnsignedMax);
}

#[test]
fn non_exact_umax_orderings_and_types_are_typed_refusals() {
    super::integer::check_non_exact_orderings_and_types_are_typed_refusals(
        MinMax::UnsignedMax.intrinsic(),
    );
}

#[test]
fn malformed_umax_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals(MinMax::UnsignedMax.intrinsic());
}

#[test]
fn signed_umax_type_is_a_typed_refusal() {
    super::minmax::check_signed_type_is_a_typed_refusal(MinMax::UnsignedMax);
}
