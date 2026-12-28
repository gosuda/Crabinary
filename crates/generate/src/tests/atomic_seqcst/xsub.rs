use super::*;

fn aarch64_sub_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_xsub_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    sub_base: u32,
    width: u64,
) {
    let words = aarch64_sub_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let sub = words.iter().position(|word| word & 0xffe0_fc00 == sub_base);
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        load.is_some_and(
            |load| sub.is_some_and(|sub| store.is_some_and(|store| load < sub && sub < store))
        ) && retry,
        "AArch64 {width}-bit SeqCst xsub is not a load-acquire/sub/store-release exclusive retry loop: {text:02x?}"
    );
}

fn assert_x86_negated_xadd(text: &[u8], sequence: &[u8], width: u64) {
    let position = text
        .windows(sequence.len())
        .position(|window| window == sequence)
        .unwrap_or_else(|| {
            panic!("x86 {width}-bit SeqCst xsub has no pinned lock-xadd bytes: {text:02x?}")
        });
    let prefix = &text[position.saturating_sub(12)..position];
    let negated = match width {
        8 => prefix
            .windows(2)
            .any(|window| window[0] == 0xf6 && window[1] & 0xf8 == 0xd8),
        16 => prefix
            .windows(3)
            .any(|window| window[0] == 0x66 && window[1] == 0xf7 && window[2] & 0xf8 == 0xd8),
        32 => prefix
            .windows(2)
            .any(|window| window[0] == 0xf7 && window[1] & 0xf8 == 0xd8),
        64 => prefix.windows(3).any(|window| {
            (window[0] == 0x48 || window[0] == 0x49)
                && window[1] == 0xf7
                && window[2] & 0xf8 == 0xd8
        }),
        _ => unreachable!("the xsub widths are 8, 16, 32, or 64 bits"),
    };
    assert!(
        negated,
        "x86 {width}-bit SeqCst xsub has no width-correct neg before its lock xadd: {text:02x?}"
    );
}

fn check_exact_xsub_widths_match_object_oracles() {
    let shapes = [
        (
            U8,
            vec![0xf0, 0x0f, 0xc0, 0x07],
            0x085f_fc00,
            0x0818_fc00,
            0x4b00_0000,
            8,
        ),
        (
            U16,
            vec![0xf0, 0x66, 0x0f, 0xc1, 0x07],
            0x485f_fc00,
            0x4818_fc00,
            0x4b00_0000,
            16,
        ),
        (
            U32,
            vec![0xf0, 0x0f, 0xc1, 0x07],
            0x885f_fc00,
            0x8818_fc00,
            0x4b00_0000,
            32,
        ),
        (
            U64,
            vec![0xf0, 0x48, 0x0f, 0xc1, 0x07],
            0xc85f_fc00,
            0xc818_fc00,
            0xcb00_0000,
            64,
        ),
    ];
    for (layout, x86_xsub, load_base, store_base, sub_base, width) in shapes {
        let x86 = super::integer::exact_integer_rmw("atomic_xsub", X86_64_LINUX, layout)
            .expect("x86 SeqCst xsub generation succeeds");
        let x86_text = text(&x86);
        assert_x86_negated_xadd(&x86_text, &x86_xsub, width);
        let aarch64 = super::integer::exact_integer_rmw("atomic_xsub", AARCH64_LINUX, layout)
            .expect("AArch64 SeqCst xsub generation succeeds");
        assert_aarch64_xsub_loop(&text(&aarch64), load_base, store_base, sub_base, width);
    }
}

#[test]
fn exact_xsub_widths_match_object_oracles() {
    check_exact_xsub_widths_match_object_oracles();
}

#[test]
fn exact_xsub_orderings_match_seqcst_object_oracle() {
    super::integer::check_exact_rmw_orderings_match_seqcst_object_oracle("atomic_xsub");
}

#[test]
fn non_exact_xsub_orderings_and_types_are_typed_refusals() {
    super::integer::check_invalid_ordering_bits_and_i128_are_typed_refusals("atomic_xsub");
}

#[test]
fn malformed_xsub_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals("atomic_xsub");
}
