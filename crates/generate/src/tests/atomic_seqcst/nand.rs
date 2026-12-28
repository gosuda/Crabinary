use super::*;

fn aarch64_nand_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_nand_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    and_base: u32,
    not_base: u32,
    width: u64,
) {
    let words = aarch64_nand_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let position_between = |low: usize, high: usize, base: u32| {
        words[low + 1..high]
            .iter()
            .position(|word| word & 0xffe0_fc00 == base)
    };
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    let operations = load.zip(store).and_then(|(load, store)| {
        position_between(load, store, and_base).zip(position_between(load, store, not_base))
    });
    let ordered = load.zip(store).is_some_and(|(load, store)| load < store)
        && operations.is_some_and(|(and, not)| and < not);
    assert!(
        ordered && retry,
        "AArch64 {width}-bit SeqCst atomic-nand is not a load-acquire/and-not/store-release exclusive retry loop: {text:02x?}"
    );
}

fn wide_rex(byte: u8) -> bool {
    (0x48..=0x4f).contains(&byte) && byte & 8 == 8
}

fn assert_x86_nand_loop(text: &[u8], width: u64) {
    let position = super::x86::cmpxchg_position(text, width).unwrap_or_else(|| {
        panic!("x86 {width}-bit SeqCst atomic-nand has no width-correct lock cmpxchg: {text:02x?}")
    });
    let before = &text[position.saturating_sub(16)..position];
    let and = before
        .windows(3)
        .enumerate()
        .find_map(|(index, window)| (wide_rex(window[0]) && window[1] == 0x23).then_some(index));
    let not = before.windows(3).enumerate().find_map(|(index, window)| {
        (wide_rex(window[0])
            && window[1] == 0xf7
            && window[2] >> 6 == 3
            && window[2] & 0x38 == 0x10)
            .then_some(index)
    });
    let ordered = and.zip(not).is_some_and(|(and, not)| and < not);
    assert!(
        ordered && super::x86::retry_after(text, position),
        "x86 {width}-bit SeqCst atomic-nand is not a wide-and-not lock-cmpxchg retry loop: {text:02x?}"
    );
}

fn check_exact_nand_widths_match_object_oracles() {
    let shapes = [
        (U8, 0x085f_fc00, 0x0818_fc00, 0x0a00_0000, 0x2a20_0000, 8),
        (U16, 0x485f_fc00, 0x4818_fc00, 0x0a00_0000, 0x2a20_0000, 16),
        (U32, 0x885f_fc00, 0x8818_fc00, 0x0a00_0000, 0x2a20_0000, 32),
        (U64, 0xc85f_fc00, 0xc818_fc00, 0x8a00_0000, 0xaa20_0000, 64),
    ];
    for (layout, load_base, store_base, and_base, not_base, width) in shapes {
        let x86 = super::integer::exact_integer_rmw("atomic_nand", X86_64_LINUX, layout)
            .expect("x86 SeqCst nand generation succeeds");
        assert_x86_nand_loop(&text(&x86), width);
        let aarch64 = super::integer::exact_integer_rmw("atomic_nand", AARCH64_LINUX, layout)
            .expect("AArch64 SeqCst nand generation succeeds");
        assert_aarch64_nand_loop(
            &text(&aarch64),
            load_base,
            store_base,
            and_base,
            not_base,
            width,
        );
    }
}

#[test]
fn exact_nand_widths_match_object_oracles() {
    check_exact_nand_widths_match_object_oracles();
}

#[test]
fn exact_nand_orderings_match_seqcst_object_oracle() {
    super::integer::check_exact_rmw_orderings_match_seqcst_object_oracle("atomic_nand");
}

#[test]
fn non_exact_nand_orderings_and_types_are_typed_refusals() {
    super::integer::check_invalid_ordering_bits_and_i128_are_typed_refusals("atomic_nand");
}

#[test]
fn malformed_nand_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals("atomic_nand");
}
