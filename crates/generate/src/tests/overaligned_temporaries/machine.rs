//! Machine-code shape checks for over-aligned temporary memory.

fn ordered(text: &[u8], needles: &[&[u8]]) -> bool {
    let mut start = 0usize;
    for needle in needles {
        let Some(relative) = text.get(start..).and_then(|tail| {
            tail.windows(needle.len())
                .position(|window| window == *needle)
        }) else {
            return false;
        };
        start += relative + needle.len();
    }
    true
}

/// Whether a 32-byte-aligned temporary is padded, aligned, filled, then copied to aligned destination memory.
pub(super) fn x86_copying_temp_is_aligned(text: &[u8]) -> bool {
    let allocate_padded_frame = &[0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00];
    let pad_temporary = &[0x4d, 0x8d, 0x4a, 0x1f];
    let align_temporary = &[0x49, 0x83, 0xe1, 0xe0];
    let fill_temporary = &[0x49, 0xc7, 0x01, 0x07, 0x00, 0x00, 0x00];
    let align_destination = &[0x48, 0x83, 0xe6, 0xe0];
    let copy_first_word = &[0x48, 0x89, 0x06];
    let read_result = &[0x48, 0x8b, 0x06];
    ordered(
        text,
        &[
            allocate_padded_frame,
            pad_temporary,
            align_temporary,
            fill_temporary,
            align_destination,
            copy_first_word,
            read_result,
        ],
    )
}

/// Whether repeated over-aligned elements are staged in aligned memory and copied at both element offsets.
pub(super) fn x86_repeat_temp_is_aligned(text: &[u8]) -> bool {
    let allocate_padded_frame = &[0x48, 0x81, 0xec, 0xa0, 0x00, 0x00, 0x00];
    let pad_temporary = &[0x48, 0x81, 0xc0, 0x1f, 0x00, 0x00, 0x00];
    let align_temporary = &[0x48, 0x83, 0xe0, 0xe0];
    let fill_temporary = &[0x48, 0xc7, 0x00, 0x07, 0x00, 0x00, 0x00];
    let align_destination = &[0x48, 0x83, 0xe1, 0xe0];
    let copy_first_element = &[0x48, 0x89, 0x11];
    let copy_second_element = &[0x48, 0x89, 0x51, 0x20];
    let read_result = &[0x48, 0x8b, 0x01];
    ordered(
        text,
        &[
            allocate_padded_frame,
            pad_temporary,
            align_temporary,
            fill_temporary,
            align_destination,
            copy_first_element,
            copy_second_element,
            read_result,
        ],
    )
}
