use super::reject_damaged_archive;

fn reject_forged_staticlib(name: &str, prefix: &str, expected: &[u8; 64]) {
    let action = format!(
        r"printf '!<arch>\n%-16s%-12s%-6s%-6s%-8s%-10s`\n' forged.o/ 0 0 0 100644 64 > out/libprobe.a
    printf '{prefix}' >> out/libprobe.a
    /usr/bin/truncate -s 132 out/libprobe.a"
    );
    reject_damaged_archive(name, "staticlib", &action, |_, damaged| {
        let (header, member) = damaged.split_at(68);
        assert_eq!(
            header,
            b"!<arch>\nforged.o/       0           0     0     100644  64        `\n"
        );
        assert_eq!(member, expected);
    });
}

#[test]
fn third_staticlib_rejects_llvm_stream_extending_past_member_over_ipc() {
    let mut wrapper = [0; 64];
    wrapper[..4].copy_from_slice(b"\xde\xc0\x17\x0b");
    wrapper[8..12].copy_from_slice(&20_u32.to_le_bytes());
    wrapper[12..16].copy_from_slice(&48_u32.to_le_bytes());
    wrapper[20..24].copy_from_slice(b"BC\xc0\xde");
    reject_forged_staticlib(
        "third-staticlib-wrapper-bounds",
        r"\336\300\027\013\000\000\000\000\024\000\000\000\060\000\000\000\000\000\000\000BC\300\336",
        &wrapper,
    );
}

#[test]
fn third_staticlib_rejects_raw_bitcode_magic_without_payload_over_ipc() {
    let mut raw = [0; 64];
    raw[..4].copy_from_slice(b"BC\xc0\xde");
    reject_forged_staticlib("third-staticlib-raw-magic", r"BC\300\336", &raw);
}
