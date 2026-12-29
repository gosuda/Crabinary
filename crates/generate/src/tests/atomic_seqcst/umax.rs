use super::minmax::MinMax;

#[test]
fn exact_umax_widths_match_object_oracles() {
    super::minmax::check_exact_widths_match_object_oracles(MinMax::UnsignedMax);
}

#[test]
fn exact_umax_orderings_match_seqcst_object_oracle() {
    super::integer::check_exact_rmw_orderings_match_seqcst_object_oracle(
        MinMax::UnsignedMax.intrinsic(),
    );
}

#[test]
fn invalid_umax_ordering_bits_and_128_bit_width_are_typed_refusals() {
    super::integer::check_invalid_ordering_bits_and_i128_are_typed_refusals(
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

#[test]
fn pointer_umax_type_shape_is_a_typed_refusal() {
    super::minmax::check_pointer_type_shape_is_a_typed_refusal(MinMax::UnsignedMax);
}
