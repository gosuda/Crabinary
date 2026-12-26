use instance::body::{SymbolId, SymbolKind};
use instance::constant::RelocTarget;

use super::i128_abi::text_bytes;
use super::object_bytes;
use super::pointer_constants::{check_relocation_targets, expected_relocations, pointer_record};

const ADDEND: i64 = 0x1234_5678_9abc_def0;
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn x86_has_full_width_addend(text: &[u8]) -> bool {
    let immediate = ADDEND.to_le_bytes();
    let constant = text.windows(10).any(|window| {
        (0x48..=0x4f).contains(&window[0])
            && (0xb8..=0xbf).contains(&window[1])
            && window[2..10] == immediate
    });
    let add = text.windows(2).any(|window| {
        (0x48..=0x4f).contains(&window[0]) && matches!(window[1], 0x01 | 0x03 | 0x8d)
    });
    constant && add
}

fn aarch64_constant_chunks(words: &[u32]) -> [bool; 4] {
    let mut seen = [false; 4];
    for word in words {
        if !matches!(word >> 23, 0x1a5 | 0x1e5) {
            continue;
        }
        let shift = ((word >> 21) & 3) as usize;
        let immediate = ((word >> 5) & 0xffff) as u16;
        if i64::from(immediate) == ((ADDEND >> (shift * 16)) & 0xffff) {
            seen[shift] = true;
        }
    }
    seen
}

fn aarch64_has_full_width_addend(text: &[u8]) -> bool {
    let words = text
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .collect::<Vec<_>>();
    let chunks = aarch64_constant_chunks(&words);
    let add = words.iter().any(|word| (word & 0xffe0_0000) == 0x8b00_0000);
    chunks.iter().all(|seen| *seen) && add
}

fn has_full_width_addend(triple: &str, text: &[u8]) -> bool {
    if triple.starts_with("x86_64") {
        x86_has_full_width_addend(text)
    } else {
        aarch64_has_full_width_addend(text)
    }
}

fn check_large_pointer_addends_use_full_width_machine_constants() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        let record = pointer_record(
            triple,
            RelocTarget::Symbol(SymbolId(0)),
            ADDEND,
            SymbolKind::Data,
        )
        .expect("a full-width pointer addend lowers");
        check_relocation_targets(
            &record,
            expected_relocations(triple),
            "pointee",
            None,
            triple,
        );
        let bytes = object_bytes(&record);
        object::File::parse(bytes.as_slice()).expect("the emitted object parses");
        let text = text_bytes(&bytes);
        assert!(
            has_full_width_addend(triple, &text),
            "{triple} dropped or truncated the pointer addend: {text:02x?}"
        );
    }
}

#[test]
fn large_pointer_addends_use_full_width_machine_constants() {
    check_large_pointer_addends_use_full_width_machine_constants();
}
