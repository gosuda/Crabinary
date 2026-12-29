use super::minmax::MinMax;

#[test]
fn exact_smax_widths_match_object_oracles() {
    super::minmax::check_exact_widths_match_object_oracles(MinMax::SignedMax);
}

#[test]
fn exact_smax_orderings_match_seqcst_object_oracle() {
    super::integer::check_exact_rmw_orderings_match_seqcst_object_oracle_with_layout(
        MinMax::SignedMax.intrinsic(),
        super::I64,
    );
}

#[test]
fn invalid_smax_ordering_bits_and_128_bit_width_are_typed_refusals() {
    super::integer::check_invalid_ordering_bits_and_i128_are_typed_refusals_with_layout(
        MinMax::SignedMax.intrinsic(),
        super::I64,
    );
}

#[test]
fn malformed_smax_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals_with_layout(
        MinMax::SignedMax.intrinsic(),
        super::I64,
    );
}

#[test]
fn unsigned_smax_type_is_a_typed_refusal() {
    super::minmax::check_unsigned_type_is_a_typed_refusal(MinMax::SignedMax);
}

#[test]
fn pointer_smax_type_shape_is_a_typed_refusal() {
    super::minmax::check_pointer_type_shape_is_a_typed_refusal(MinMax::SignedMax);
}
