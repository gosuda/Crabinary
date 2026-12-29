use super::*;

fn aarch64_or_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_or_loop(text: &[u8], load_base: u32, store_base: u32, or_base: u32, width: u64) {
    let words = aarch64_or_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let between = |low: usize, high: usize| {
        words[low + 1..high]
            .iter()
            .any(|word| word & 0xffe0_fc00 == or_base)
    };
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(|load| store.is_some_and(|store| load < store && between(load, store)))
            && retry,
        "AArch64 {width}-bit SeqCst atomic-or is not a load-acquire/or/store-release exclusive retry loop: {text:02x?}"
    );
}

fn assert_x86_or_loop(text: &[u8], width: u64) {
    let position = super::x86::cmpxchg_position(text, width).unwrap_or_else(|| {
        panic!("x86 {width}-bit SeqCst atomic-or has no width-correct lock cmpxchg: {text:02x?}")
    });
    let before = &text[position.saturating_sub(16)..position];
    let or = before
        .windows(3)
        .any(|window| (0x48..=0x4f).contains(&window[0]) && window[1] == 0x0b);
    assert!(
        or && super::x86::retry_after(text, position),
        "x86 {width}-bit SeqCst atomic-or is not a wide-or lock-cmpxchg retry loop: {text:02x?}"
    );
}

fn check_exact_or_widths_match_object_oracles() {
    let shapes = [
        (U8, 0x085f_fc00, 0x0818_fc00, 0x2a00_0000, 8),
        (U16, 0x485f_fc00, 0x4818_fc00, 0x2a00_0000, 16),
        (U32, 0x885f_fc00, 0x8818_fc00, 0x2a00_0000, 32),
        (U64, 0xc85f_fc00, 0xc818_fc00, 0xaa00_0000, 64),
    ];
    for (layout, load_base, store_base, or_base, width) in shapes {
        let x86 = super::integer::exact_integer_rmw("atomic_or", X86_64_LINUX, layout)
            .expect("x86 SeqCst or generation succeeds");
        assert_x86_or_loop(&text(&x86), width);
        let aarch64 = super::integer::exact_integer_rmw("atomic_or", AARCH64_LINUX, layout)
            .expect("AArch64 SeqCst or generation succeeds");
        assert_aarch64_or_loop(&text(&aarch64), load_base, store_base, or_base, width);
    }
}

#[test]
fn exact_or_widths_match_object_oracles() {
    check_exact_or_widths_match_object_oracles();
}

#[test]
fn exact_or_orderings_match_seqcst_object_oracle() {
    super::integer::check_exact_rmw_orderings_match_seqcst_object_oracle("atomic_or");
}

#[test]
fn non_exact_or_orderings_and_types_are_typed_refusals() {
    super::integer::check_invalid_ordering_bits_and_i128_are_typed_refusals("atomic_or");
}

#[test]
fn malformed_or_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals("atomic_or");
}
