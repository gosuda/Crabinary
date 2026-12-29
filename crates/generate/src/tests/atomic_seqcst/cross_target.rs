use object::{Architecture, BinaryFormat};

use super::*;

fn x86_load(text: &[u8]) -> bool {
    text.windows(3).any(|window| {
        window[0] & 0xf8 == 0x48 && window[1] == 0x8b && window[2] >> 6 == 0 && (window[2] & 7) != 5
    })
}

fn x86_store_before_fence(text: &[u8]) -> bool {
    let Some(fence) = text
        .windows(3)
        .position(|window| window == [0x0f, 0xae, 0xf0])
    else {
        return false;
    };
    text[..fence].windows(3).any(|window| {
        window[0] & 0xf8 == 0x48 && window[1] == 0x89 && window[2] >> 6 == 0 && (window[2] & 7) != 5
    })
}

fn aarch64_atomic(text: &[u8], store: bool) -> bool {
    let operation = if store { 0xc89f_fc00 } else { 0xc8df_fc00 };
    text.as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .any(|word| word & 0xffff_fc00 == operation)
}

fn check_volatile_memory_cross_target_objects_match_architecture_oracles() {
    for (triple, binary_format, architecture) in [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (
            "x86_64-linux-android",
            BinaryFormat::Elf,
            Architecture::X86_64,
        ),
        (
            "aarch64-linux-android",
            BinaryFormat::Elf,
            Architecture::Aarch64,
        ),
        (
            "x86_64-pc-windows-msvc",
            BinaryFormat::Coff,
            Architecture::X86_64,
        ),
        (
            "aarch64-pc-windows-msvc",
            BinaryFormat::Coff,
            Architecture::Aarch64,
        ),
        (
            "x86_64-apple-darwin",
            BinaryFormat::MachO,
            Architecture::X86_64,
        ),
        (
            "aarch64-apple-darwin",
            BinaryFormat::MachO,
            Architecture::Aarch64,
        ),
        (
            "x86_64-apple-ios",
            BinaryFormat::MachO,
            Architecture::X86_64,
        ),
        (
            "aarch64-apple-ios",
            BinaryFormat::MachO,
            Architecture::Aarch64,
        ),
        (
            "aarch64-apple-ios-sim",
            BinaryFormat::MachO,
            Architecture::Aarch64,
        ),
    ] {
        for store in [false, true] {
            let record = record_with_consts(store, triple, U64, vec![ATOMIC_ORDERING_SEQ_CST, 1])
                .expect("volatile atomic object generation succeeds");
            let emitted = object_bytes(&record);
            let object = object::File::parse(emitted.as_slice()).expect("the object parses");
            assert_eq!(object.format(), binary_format);
            assert_eq!(object.architecture(), architecture);
            let bytes = text(&record);
            let matched = match architecture {
                Architecture::X86_64 if store => x86_store_before_fence(&bytes),
                Architecture::X86_64 => x86_load(&bytes),
                Architecture::Aarch64 => aarch64_atomic(&bytes, store),
                _ => false,
            };
            assert!(
                matched,
                "{triple} volatile atomic {} does not match its architecture object oracle: {bytes:02x?}",
                if store { "store" } else { "load" }
            );
        }
    }
}

#[test]
fn volatile_memory_cross_target_objects_match_architecture_oracles() {
    check_volatile_memory_cross_target_objects_match_architecture_oracles();
}
