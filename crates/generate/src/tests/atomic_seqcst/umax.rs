use super::*;

fn aarch64_umax_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_umax_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    compare: u32,
    width: u64,
) {
    const CSEL_HI: u32 = 0x9a9a_837c;
    let words = aarch64_umax_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let compare_position = words.iter().position(|word| *word == compare);
    let select = words.iter().position(|word| *word == CSEL_HI);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let ordered = load
        .zip(compare_position)
        .zip(select)
        .zip(store)
        .is_some_and(|(((load, compare), select), store)| {
            load < compare && compare < select && select < store
        });
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    assert!(
        ordered && retry,
        "AArch64 {width}-bit SeqCst atomic-umax is not a load-acquire/unsigned-compare-select/store-release exclusive retry loop: {text:02x?}"
    );
}

fn wide_rex(byte: u8) -> bool {
    (0x48..=0x4f).contains(&byte) && byte & 8 == 8
}

fn register_mode(byte: u8) -> bool {
    byte >> 6 == 3
}

fn compare_position(text: &[u8], width: u64) -> Option<usize> {
    match width {
        8 => (0..text.len().saturating_sub(1)).find(|index| {
            text[*index] == 0x38
                && text
                    .get(*index + 1)
                    .is_some_and(|byte| register_mode(*byte))
        }),
        16 => (0..text.len().saturating_sub(2))
            .find(|index| {
                text[*index] == 0x66
                    && text[*index + 1] == 0x39
                    && text
                        .get(*index + 2)
                        .is_some_and(|byte| register_mode(*byte))
            })
            .map(|index| index + 1)
            .or_else(|| {
                (0..text.len().saturating_sub(3)).find_map(|index| {
                    (text[index] == 0x66
                        && (0x40..=0x4f).contains(&text[index + 1])
                        && !wide_rex(text[index + 1])
                        && text[index + 2] == 0x39
                        && text.get(index + 3).is_some_and(|byte| register_mode(*byte)))
                    .then_some(index + 2)
                })
            }),
        32 => (0..text.len().saturating_sub(1)).find(|index| {
            text[*index] == 0x39
                && text
                    .get(*index + 1)
                    .is_some_and(|byte| register_mode(*byte))
                && index
                    .checked_sub(1)
                    .is_none_or(|prior| text[prior] != 0x66 && !wide_rex(text[prior]))
        }),
        64 => (0..text.len().saturating_sub(2)).find(|index| {
            wide_rex(text[*index])
                && text[*index + 1] == 0x39
                && text
                    .get(*index + 2)
                    .is_some_and(|byte| register_mode(*byte))
        }),
        _ => None,
    }
}

fn cmovae_position(text: &[u8]) -> Option<usize> {
    (0..text.len().saturating_sub(3)).find(|index| {
        wide_rex(text[*index])
            && text[*index + 1] == 0x0f
            && text[*index + 2] == 0x43
            && text
                .get(*index + 3)
                .is_some_and(|byte| register_mode(*byte))
    })
}

fn assert_x86_umax_loop(text: &[u8], width: u64) {
    let position = super::x86::cmpxchg_position(text, width).unwrap_or_else(|| {
        panic!("x86 {width}-bit SeqCst atomic-umax has no width-correct lock cmpxchg: {text:02x?}")
    });
    let before = &text[position.saturating_sub(20)..position];
    let ordered = compare_position(before, width)
        .zip(cmovae_position(before))
        .is_some_and(|(compare, select)| compare < select);
    assert!(
        ordered && super::x86::retry_after(text, position),
        "x86 {width}-bit SeqCst atomic-umax is not a width-compare/cmovae lock-cmpxchg retry loop: {text:02x?}"
    );
}

fn check_exact_umax_widths_match_object_oracles() {
    let shapes = [
        (U8, 0x085f_fc00, 0x0818_fc00, 0x6b3a_037f, 8),
        (U16, 0x485f_fc00, 0x4818_fc00, 0x6b3a_237f, 16),
        (U32, 0x885f_fc00, 0x8818_fc00, 0x6b1a_037f, 32),
        (U64, 0xc85f_fc00, 0xc818_fc00, 0xeb1a_037f, 64),
    ];
    for (layout, load_base, store_base, compare, width) in shapes {
        let x86 = super::integer::exact_integer_rmw("atomic_umax", X86_64_LINUX, layout)
            .expect("x86 SeqCst umax generation succeeds");
        assert_x86_umax_loop(&text(&x86), width);
        let aarch64 = super::integer::exact_integer_rmw("atomic_umax", AARCH64_LINUX, layout)
            .expect("AArch64 SeqCst umax generation succeeds");
        assert_aarch64_umax_loop(&text(&aarch64), load_base, store_base, compare, width);
    }
}

fn check_signed_umax_type_is_a_typed_refusal() {
    let raw = super::integer::signed_integer_rmw("atomic_umax");
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("signed atomic-umax fixture verifies");
    assert_eq!(
        generate(body, abis, options())
            .expect_err("a signed atomic-umax type is refused")
            .name(),
        "atomics"
    );
}

#[test]
fn exact_umax_widths_match_object_oracles() {
    check_exact_umax_widths_match_object_oracles();
}

#[test]
fn non_exact_umax_orderings_and_types_are_typed_refusals() {
    super::integer::check_non_exact_orderings_and_types_are_typed_refusals("atomic_umax");
}

#[test]
fn malformed_umax_shapes_are_typed_refusals() {
    super::integer::check_malformed_shapes_are_typed_refusals("atomic_umax");
}

#[test]
fn signed_umax_type_is_a_typed_refusal() {
    check_signed_umax_type_is_a_typed_refusal();
}
