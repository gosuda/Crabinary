fn cmpxchg_shape(width: u64) -> (u8, bool, bool) {
    match width {
        8 => (0xb0, false, false),
        16 => (0xb1, true, false),
        32 => (0xb1, false, false),
        64 => (0xb1, false, true),
        _ => unreachable!("the integer atomic widths are 8, 16, 32, or 64 bits"),
    }
}

pub(super) fn cmpxchg_width_matches(text: &[u8], index: usize, width: u64) -> bool {
    let rex = index > 0 && (0x40..=0x4f).contains(&text[index - 1]);
    let wide = rex && text[index - 1] & 8 == 8;
    let prefix_end = index - usize::from(rex);
    let prefixes = &text[prefix_end.saturating_sub(4)..prefix_end];
    let (opcode, operand_size, expected_wide) = cmpxchg_shape(width);
    text[index + 1] == opcode
        && prefixes.contains(&0xf0)
        && prefixes.contains(&0x66) == operand_size
        && wide == expected_wide
}

pub(super) fn cmpxchg_position(text: &[u8], width: u64) -> Option<usize> {
    (0..text.len().saturating_sub(2)).find(|index| {
        text[*index] == 0x0f
            && cmpxchg_width_matches(text, *index, width)
            && text.get(*index + 2).is_some_and(|modrm| modrm >> 6 != 3)
    })
}

pub(super) fn retry_after(text: &[u8], position: usize) -> bool {
    let end = (position + 14).min(text.len());
    let after = &text[position + 3..end];
    after
        .windows(2)
        .any(|window| window[0] == 0x75 && window[1] >= 0x80)
        || after
            .windows(6)
            .any(|window| window[0] == 0x0f && window[1] == 0x85 && window[5] == 0xff)
}
