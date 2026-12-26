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
    ordered(text, &[destination, seed, call, read_result])
}

/// Whether an AArch64 indirect-return callee writes `x0` through the `x8` result pointer.
pub(super) fn aarch64_callee_uses_hidden_return_memory(text: &[u8]) -> bool {
    text.windows(4)
        .any(|window| window == [0x00, 0x01, 0x00, 0xf9])
}

/// Whether an AArch64 caller passes `sp` in `x8` and reads the returned memory after the call.
pub(super) fn aarch64_call_passes_destination_and_reads_memory(text: &[u8]) -> bool {
    ordered(
        text,
        &[
            &[0xe8, 0x03, 0x00, 0x91],
            &[0xe0, 0x00, 0x80, 0xd2],
            &[0x80, 0x00, 0x3f, 0xd6],
            &[0xe0, 0x03, 0x40, 0xf8],
        ],
    )
}
