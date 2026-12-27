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
    let mut cursor = index;
    let rex = if cursor > 0 && (0x40..=0x4f).contains(&text[cursor - 1]) {
        cursor -= 1;
        Some(text[cursor])
    } else {
        None
    };
    let operand_size = cursor > 0 && text[cursor - 1] == 0x66;
    if operand_size {
        cursor -= 1;
    }
    let locked = cursor > 0 && text[cursor - 1] == 0xf0;
    let wide = rex.is_some_and(|rex| rex & 8 == 8);
    let (opcode, expected_operand_size, expected_wide) = cmpxchg_shape(width);
    text[index + 1] == opcode
        && locked
        && operand_size == expected_operand_size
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
