//! Small machine-code shape checks for indirect-return call boundaries.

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

fn position_concat(text: &[u8], first: &[u8], second: &[u8]) -> Option<usize> {
    text.windows(first.len() + second.len())
        .position(|window| window.starts_with(first) && window.ends_with(second))
}

fn ordered_after(text: &[u8], start: usize, needles: &[&[u8]]) -> bool {
    let mut start = start;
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

/// Whether an x86-64 indirect-return callee writes its seed argument through the hidden pointer.
pub(super) fn x86_callee_uses_hidden_return_memory(text: &[u8], windows: bool) -> bool {
    let store_seed: &[u8] = if windows {
        &[0x48, 0x89, 0x11]
    } else {
        &[0x48, 0x89, 0x37]
    };
    let return_hidden: &[u8] = if windows {
        &[0x48, 0x89, 0xc8]
    } else {
        &[0x48, 0x89, 0xf8]
    };
    ordered(text, &[store_seed, return_hidden])
}

/// Whether an x86-64 caller passes the destination address and reads the returned memory.
pub(super) fn x86_call_passes_destination_and_reads_memory(text: &[u8], windows: bool) -> bool {
    let destination: &[u8] = if windows {
        &[0x48, 0x8d, 0x4c, 0x24, 0x20]
    } else {
        &[0x48, 0x8d, 0x3c, 0x24]
    };
    let seed: &[u8] = if windows {
        &[0xba, 0x07, 0x00, 0x00, 0x00]
    } else {
        &[0xbe, 0x07, 0x00, 0x00, 0x00]
    };
    let call: &[u8] = if windows {
        &[0xff, 0xd6]
    } else {
        &[0x41, 0xff, 0xd0]
    };
    let read_result: &[u8] = if windows {
        &[0x48, 0x8b, 0x44, 0x24, 0x20]
    } else {
        &[0x48, 0x8b, 0x04, 0x24]
    };
    let Some(start) = position_concat(text, destination, seed) else {
        return false;
    };
    ordered_after(
        text,
        start + destination.len() + seed.len(),
        &[call, read_result],
    )
}

/// Whether an `AArch64` indirect-return callee writes `x0` through the `x8` result pointer.
pub(super) fn aarch64_callee_uses_hidden_return_memory(text: &[u8]) -> bool {
    text.windows(4)
        .any(|window| window == [0x00, 0x01, 0x00, 0xf9])
}

/// Whether an `AArch64` caller passes `sp` in `x8` and reads the returned memory after the call.
pub(super) fn aarch64_call_passes_destination_and_reads_memory(text: &[u8]) -> bool {
    let destination = &[0xe8, 0x03, 0x00, 0x91];
    let seed = &[0xe0, 0x00, 0x80, 0xd2];
    let Some(start) = position_concat(text, destination, seed) else {
        return false;
    };
    ordered_after(
        text,
        start + destination.len() + seed.len(),
        &[&[0x80, 0x00, 0x3f, 0xd6], &[0xe0, 0x03, 0x40, 0xf8]],
    )
}

/// Whether an x86-64 caller aligns an over-aligned return destination before and after the call.
pub(super) fn x86_overaligned_return_call_aligns_memory(text: &[u8]) -> bool {
    let allocate_padded_frame = &[0x48, 0x83, 0xec, 0x50];
    let align_destination = &[0x48, 0x83, 0xe7, 0xe0];
    let seed = &[0xbe, 0x07, 0x00, 0x00, 0x00];
    let call = &[0x41, 0xff, 0xd0];
    let align_result = &[0x48, 0x83, 0xe3, 0xe0];
    let read_result = &[0x48, 0x8b, 0x03];
    ordered(
        text,
        &[
            allocate_padded_frame,
            align_destination,
            seed,
            call,
            align_result,
            read_result,
        ],
    )
}
