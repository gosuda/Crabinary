pub(super) fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex byte"))
        .collect()
}

pub(super) fn x86_counterexample(prefix: &str) -> Vec<u8> {
    hex_bytes(&format!(
        "554889e54883ec10{prefix}483bc6410f94c14889042444884c2408488b0424480fb65424084883c4104889ec5dc3"
    ))
}

pub(super) fn aarch64_counterexample(load: u32, store: u32, cset: u32) -> Vec<u8> {
    [
        0xa9bf_7bfd,
        0x9100_03fd,
        0xf81f_0ffc,
        0xa9bf_6ffa,
        0xa9bf_67f8,
        0xd100_43ff,
        0xaa00_03f9,
        0xaa01_03fa,
        0xaa02_03fc,
        load,
        0xeb1a_037f,
        0x5400_0061,
        store,
        0xb5ff_ff98,
        0xeb1a_037f,
        cset,
        0xf800_03fb,
        0x3800_83e9,
        0xf840_03e0,
        0x3840_83e1,
        0x9100_43ff,
        0xa8c1_67f8,
        0xa8c1_6ffa,
        0xf841_07fc,
        0xa8c1_7bfd,
        0xd65f_03c0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect()
}

pub(super) fn aarch64_retry_skip_counterexample() -> Vec<u8> {
    let mut bytes = aarch64_counterexample(0xc85f_ff3b, 0xc818_ff3c, 0x9a9f_17e9);
    bytes.splice(40..40, 0xd503_201f_u32.to_le_bytes());
    bytes
}

pub(super) fn x86_result_clobber_counterexample() -> Vec<u8> {
    let mut bytes = x86_counterexample("4889f0f0480fb117");
    bytes.splice(23..23, [0x45, 0x31, 0xc9]);
    bytes
}

pub(super) fn aarch64_result_clobber_counterexample() -> Vec<u8> {
    let mut bytes = aarch64_counterexample(0xc85f_ff3b, 0xc818_ff3c, 0x9a9f_17e9);
    bytes.splice(56..56, 0xaa1a_03fb_u32.to_le_bytes());
    bytes
}

pub(super) fn aarch64_input_clobber_counterexample() -> Vec<u8> {
    let mut bytes = aarch64_counterexample(0xc85f_ff3b, 0xc818_ff3c, 0x9a9f_17e9);
    bytes.splice(36..36, 0xaa1f_03f9_u32.to_le_bytes());
    bytes
}

pub(super) fn aarch64_entry_clobber_counterexample() -> Vec<u8> {
    let mut bytes = 0xaa1f_03e0_u32.to_le_bytes().to_vec();
    bytes.extend(aarch64_counterexample(
        0xc85f_ff3b,
        0xc818_ff3c,
        0x9a9f_17e9,
    ));
    bytes
}

pub(super) fn aarch64_return_clobber_counterexample() -> Vec<u8> {
    let mut bytes = aarch64_counterexample(0xc85f_ff3b, 0xc818_ff3c, 0x9a9f_17e9);
    bytes.splice(80..80, 0xaa1f_03e0_u32.to_le_bytes());
    bytes
}
