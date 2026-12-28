use super::*;

fn aarch64_add_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_xadd_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    add_base: u32,
    width: u64,
) {
    let words = aarch64_add_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let add = words.iter().position(|word| word & 0xffe0_fc00 == add_base);
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(
            |load| add.is_some_and(|add| store.is_some_and(|store| load < add && add < store))
        ) && retry,
        "AArch64 {width}-bit SeqCst xadd is not a load-acquire/add/store-release exclusive retry loop: {text:02x?}"
    );
}

fn check_exact_xadd_widths_match_object_oracles() {
    let shapes = [
        (
            U8,
            vec![0xf0, 0x0f, 0xc0, 0x07],
            0x085f_fc00,
            0x0818_fc00,
            0x0b00_0000,
            8,
        ),
        (
            U16,
            vec![0xf0, 0x66, 0x0f, 0xc1, 0x07],
            0x485f_fc00,
            0x4818_fc00,
            0x0b00_0000,
            16,
        ),
        (
            U32,
            vec![0xf0, 0x0f, 0xc1, 0x07],
            0x885f_fc00,
            0x8818_fc00,
            0x0b00_0000,
            32,
        ),
        (
            U64,
            vec![0xf0, 0x48, 0x0f, 0xc1, 0x07],
            0xc85f_fc00,
            0xc818_fc00,
            0x8b00_0000,
            64,
        ),
    ];
    for (layout, x86_xadd, load_base, store_base, add_base, width) in shapes {
        let x86 = super::integer::exact_integer_rmw("atomic_xadd", X86_64_LINUX, layout)
            .expect("x86 SeqCst xadd generation succeeds");
        let x86_text = text(&x86);
        assert!(
            contains(&x86_text, &x86_xadd),
            "x86 {width}-bit SeqCst xadd is not the pinned lock-xadd oracle: {x86_text:02x?}"
        );
        let aarch64 = super::integer::exact_integer_rmw("atomic_xadd", AARCH64_LINUX, layout)
            .expect("AArch64 SeqCst xadd generation succeeds");
        assert_aarch64_xadd_loop(&text(&aarch64), load_base, store_base, add_base, width);
    }
}

#[test]
fn exact_xadd_widths_match_object_oracles() {
    check_exact_xadd_widths_match_object_oracles();
}

#[test]
fn exact_xadd_orderings_match_seqcst_object_oracle() {
    super::integer::check_exact_rmw_orderings_match_seqcst_object_oracle("atomic_xadd");
}

#[test]
fn non_exact_xadd_orderings_and_types_are_typed_refusals() {
    super::integer::check_invalid_ordering_bits_and_i128_are_typed_refusals("atomic_xadd");
}

#[test]
fn malformed_xadd_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals("atomic_xadd");
}
