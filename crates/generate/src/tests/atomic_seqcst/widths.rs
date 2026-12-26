use super::*;

fn check_integer_widths_lower() {
    let shapes = [
        (
            U8,
            vec![0x48, 0x0f, 0xb6, 0x07],
            vec![0x40, 0x88, 0x37],
            0x08df_fc00,
            0x089f_fc00,
        ),
        (
            U16,
            vec![0x48, 0x0f, 0xb7, 0x07],
            vec![0x66, 0x89, 0x37],
            0x48df_fc00,
            0x489f_fc00,
        ),
        (
            U32,
            vec![0x8b, 0x07],
            vec![0x89, 0x37],
            0x88df_fc00,
            0x889f_fc00,
        ),
        (
            U64,
            vec![0x48, 0x8b, 0x07],
            vec![0x48, 0x89, 0x37],
            0xc8df_fc00,
            0xc89f_fc00,
        ),
        (
            PTR,
            vec![0x48, 0x8b, 0x07],
            vec![0x48, 0x89, 0x37],
            0xc8df_fc00,
            0xc89f_fc00,
        ),
    ];
    for (layout, x86_load, x86_store, aarch64_load, aarch64_store) in shapes {
        let load =
            record(false, X86_64_LINUX, layout).expect("x86 atomic load generation succeeds");
        let store =
            record(true, X86_64_LINUX, layout).expect("x86 atomic store generation succeeds");
        assert!(
            contains(&text(&load), &x86_load),
            "x86 atomic load width shape differs"
        );
        assert_x86_store_width(&text(&store), &x86_store);
        let load =
            record(false, AARCH64_LINUX, layout).expect("AArch64 atomic load generation succeeds");
        let store =
            record(true, AARCH64_LINUX, layout).expect("AArch64 atomic store generation succeeds");
        assert_aarch64_width(&text(&load), aarch64_load, "load");
        assert_aarch64_width(&text(&store), aarch64_store, "store");
    }
}

fn assert_x86_store_width(text: &[u8], store: &[u8]) {
    let fence = text
        .windows(3)
        .position(|window| window == [0x0f, 0xae, 0xf0])
        .expect("x86 atomic store has an mfence");
    assert!(
        fence >= store.len() && text[fence - store.len()..fence] == *store,
        "x86 atomic store width shape differs: {text:02x?}"
    );
}

fn assert_aarch64_width(text: &[u8], base: u32, operation: &str) {
    assert!(
        text.as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .any(|word| word & 0xffff_fc00 == base),
        "AArch64 SeqCst atomic {operation} width shape differs: {text:02x?}"
    );
}

#[test]
fn integer_widths_lower() {
    check_integer_widths_lower();
}
