use super::*;

#[derive(Clone, Copy)]
pub(super) enum MinMax {
    UnsignedMin,
    UnsignedMax,
    SignedMax,
    SignedMin,
}

impl MinMax {
    pub(super) fn intrinsic(self) -> &'static str {
        match self {
            Self::UnsignedMin => "atomic_umin",
            Self::UnsignedMax => "atomic_umax",
            Self::SignedMax => "atomic_max",
            Self::SignedMin => "atomic_min",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::UnsignedMin => "umin",
            Self::UnsignedMax => "umax",
            Self::SignedMax => "smax",
            Self::SignedMin => "smin",
        }
    }

    fn aarch64_select(self) -> u32 {
        match self {
            Self::UnsignedMin => 0x9a9a_337c,
            Self::UnsignedMax => 0x9a9a_837c,
            Self::SignedMax => 0x9a9a_c37c,
            Self::SignedMin => 0x9a9a_b37c,
        }
    }

    fn x86_select(self) -> u8 {
        match self {
            Self::UnsignedMin => 0x46,
            Self::UnsignedMax => 0x43,
            Self::SignedMax => 0x4d,
            Self::SignedMin => 0x4e,
        }
    }

    fn signed(self) -> bool {
        matches!(self, Self::SignedMax | Self::SignedMin)
    }
}

fn aarch64_minmax_words(text: &[u8]) -> Vec<u32> {
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

fn assert_aarch64_minmax_loop(
    text: &[u8],
    load_base: u32,
    store_base: u32,
    compare: u32,
    width: u64,
    operation: MinMax,
) {
    let select_encoding = operation.aarch64_select();
    let words = aarch64_minmax_words(text);
    let load = words
        .iter()
        .position(|word| word & 0xffff_fc00 == load_base);
    let compare_position = words.iter().position(|word| *word == compare);
    let select = words.iter().position(|word| *word == select_encoding);
    let store = words
        .iter()
        .position(|word| word & 0xffff_fc00 == store_base);
    let label = operation.label();
    let ordered = load
        .zip(compare_position)
        .zip(select)
        .zip(store)
        .is_some_and(|(((load, compare), select), store)| {
            load < compare && compare < select && select < store
        });
    let retry = words.iter().any(|word| word & 0x7f00_0000 == 0x3500_0000);
    let extension = match (operation.signed(), width) {
        (true, 8) => Some(0x1300_1f7b),
        (true, 16) => Some(0x1300_3f7b),
        _ => None,
    };
    let extension_ordered = match (extension, load, compare_position) {
        (Some(encoding), Some(load), Some(compare)) => words
            .iter()
            .position(|word| *word == encoding)
            .is_some_and(|position| load < position && position < compare),
        _ => true,
    };
    assert!(
        ordered && retry && extension_ordered,
        "AArch64 {width}-bit SeqCst atomic-{label} is not a load-acquire/compare-select/store-release exclusive retry loop: {text:02x?}"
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

fn select_position(text: &[u8], select_opcode: u8) -> Option<usize> {
    (0..text.len().saturating_sub(3)).find(|index| {
        wide_rex(text[*index])
            && text[*index + 1] == 0x0f
            && text[*index + 2] == select_opcode
            && text
                .get(*index + 3)
                .is_some_and(|byte| register_mode(*byte))
    })
}

fn assert_x86_minmax_loop(text: &[u8], width: u64, operation: MinMax) {
    let label = operation.label();
    let position = super::x86::cmpxchg_position(text, width).unwrap_or_else(|| {
        panic!(
            "x86 {width}-bit SeqCst atomic-{label} has no width-correct lock cmpxchg: {text:02x?}"
        )
    });
    let before = &text[position.saturating_sub(20)..position];
    let ordered = compare_position(before, width)
        .zip(select_position(before, operation.x86_select()))
        .is_some_and(|(compare, select)| compare < select);
    assert!(
        ordered && super::x86::retry_after(text, position),
        "x86 {width}-bit SeqCst atomic-{label} is not a width-compare/select lock-cmpxchg retry loop: {text:02x?}"
    );
}

pub(super) fn check_exact_widths_match_object_oracles(operation: MinMax) {
    let shapes = if operation.signed() {
        [
            (I8, 0x085f_fc00, 0x0818_fc00, 0x6b3a_837f, 8),
            (I16, 0x485f_fc00, 0x4818_fc00, 0x6b3a_a37f, 16),
            (I32, 0x885f_fc00, 0x8818_fc00, 0x6b1a_037f, 32),
            (I64, 0xc85f_fc00, 0xc818_fc00, 0xeb1a_037f, 64),
        ]
    } else {
        [
            (U8, 0x085f_fc00, 0x0818_fc00, 0x6b3a_037f, 8),
            (U16, 0x485f_fc00, 0x4818_fc00, 0x6b3a_237f, 16),
            (U32, 0x885f_fc00, 0x8818_fc00, 0x6b1a_037f, 32),
            (U64, 0xc85f_fc00, 0xc818_fc00, 0xeb1a_037f, 64),
        ]
    };
    for (layout, load_base, store_base, compare, width) in shapes {
        let x86 = super::integer::exact_integer_rmw(operation.intrinsic(), X86_64_LINUX, layout)
            .expect("x86 SeqCst min/max generation succeeds");
        assert_x86_minmax_loop(&text(&x86), width, operation);
        let aarch64 =
            super::integer::exact_integer_rmw(operation.intrinsic(), AARCH64_LINUX, layout)
                .expect("AArch64 SeqCst min/max generation succeeds");
        assert_aarch64_minmax_loop(
            &text(&aarch64),
            load_base,
            store_base,
            compare,
            width,
            operation,
        );
    }
}

pub(super) fn check_signed_type_is_a_typed_refusal(operation: MinMax) {
    let raw = super::integer::signed_integer_rmw(operation.intrinsic());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("signed atomic min/max fixture verifies");
    assert_eq!(
        generate(body, abis, options())
            .expect_err("a signed atomic min/max type is refused")
            .name(),
        "atomics"
    );
}

pub(super) fn check_unsigned_type_is_a_typed_refusal(operation: MinMax) {
    let raw = super::integer::unsigned_integer_rmw(operation.intrinsic());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("unsigned atomic min/max fixture verifies");
    assert_eq!(
        generate(body, abis, options())
            .expect_err("an unsigned atomic signed-min/max type is refused")
            .name(),
        "atomics"
    );
}

pub(super) fn check_pointer_type_shape_is_a_typed_refusal(minmax: MinMax) {
    assert_eq!(
        super::integer::exact_integer_rmw(minmax.intrinsic(), X86_64_LINUX, PTR)
            .expect_err("a pointer-shaped atomic RMW is refused")
            .name(),
        "atomics"
    );
}
