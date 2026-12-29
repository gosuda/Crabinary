use object::{Architecture, BinaryFormat};

use super::*;

fn target_rows() -> [(&'static str, BinaryFormat, Architecture); 11] {
    [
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
    ]
}

fn object_parts(record: &crate::CodeRecord) -> (BinaryFormat, Architecture, Vec<u8>) {
    let emitted = object_bytes(record);
    let object = object::File::parse(emitted.as_slice()).expect("the object parses");
    (object.format(), object.architecture(), text(record))
}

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
    for (triple, binary_format, architecture) in target_rows() {
        for store in [false, true] {
            let record = record_with_consts(store, triple, U64, vec![ATOMIC_ORDERING_SEQ_CST, 1])
                .expect("volatile atomic object generation succeeds");
            let (format, object_architecture, bytes) = object_parts(&record);
            assert_eq!(format, binary_format);
            assert_eq!(object_architecture, architecture);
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

fn x86_locked_cmpxchg64(text: &[u8]) -> bool {
    (0..text.len().saturating_sub(4))
        .filter(|&index| {
            text[index] == 0xf0
                && text[index + 1] & 0xf0 == 0x40
                && text[index + 1] & 0x08 != 0
                && text[index + 2] == 0x0f
                && text[index + 3] == 0xb1
                && text[index + 4] >> 6 != 3
        })
        .count()
        == 1
}

fn aarch64_cbnz_target(word: u32, index: usize) -> Option<usize> {
    if !matches!(word >> 24, 0x35 | 0xb5) {
        return None;
    }
    let mut immediate = i64::from((word >> 5) & 0x7ffff);
    if immediate & 0x40000 != 0 {
        immediate -= 0x80000;
    }
    let target = i64::try_from(index)
        .ok()?
        .checked_mul(4)?
        .checked_add(immediate.checked_mul(4)?)?;
    if target < 0 {
        return None;
    }
    usize::try_from(target / 4).ok()
}

fn aarch64_cas_store_matches(load: u32, store: u32) -> bool {
    store & 0xffe0_fc00 == 0xc800_fc00
        && (load & 31) != (store & 31)
        && ((load >> 5) & 31) == ((store >> 5) & 31)
}

fn aarch64_retries_load(words: &[u32], load: usize, store: usize) -> bool {
    let status = (words[store] >> 16) & 31;
    (store + 1..words.len()).any(|branch| {
        (words[branch] & 31) == status && aarch64_cbnz_target(words[branch], branch) == Some(load)
    })
}

fn aarch64_loop_from_load(words: &[u32], load: usize) -> bool {
    (load + 1..words.len()).any(|store| {
        aarch64_cas_store_matches(words[load], words[store])
            && aarch64_retries_load(words, load, store)
    })
}

fn aarch64_exclusive_cas_loop(text: &[u8]) -> bool {
    let words: Vec<u32> = text
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect();
    (0..words.len())
        .filter(|&load| {
            words[load] & 0xffff_fc00 == 0xc85f_fc00 && aarch64_loop_from_load(&words, load)
        })
        .count()
        == 1
}

fn cas_raw(triple: &str, weak: bool) -> RawInstance {
    let mut raw = cas::harness::cas_raw(
        triple,
        U64,
        cas::harness::U64_PAIR,
        vec![ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST],
    );
    if weak {
        let TerminatorKind::Call {
            callee: Callee::Intrinsic { name, .. },
            ..
        } = cas::harness::mutate_cas_call(&mut raw)
        else {
            panic!("the cas test terminator is an intrinsic call")
        };
        assert_eq!(name, "atomic_cxchg");
        *name = "atomic_cxchgweak".to_owned();
    }
    raw
}

fn check_cas_cross_target_objects_match_architecture_oracles() {
    for (triple, binary_format, architecture) in target_rows() {
        for weak in [false, true] {
            let record = generate_raw(cas_raw(triple, weak))
                .expect("compare-exchange object generation succeeds");
            let (format, object_architecture, bytes) = object_parts(&record);
            assert_eq!(format, binary_format);
            assert_eq!(object_architecture, architecture);
            let matched = match architecture {
                Architecture::X86_64 => x86_locked_cmpxchg64(&bytes),
                Architecture::Aarch64 => aarch64_exclusive_cas_loop(&bytes),
                _ => false,
            };
            assert!(
                matched,
                "{triple} weak={weak} compare-exchange does not match its architecture object oracle: {bytes:02x?}"
            );
        }
    }
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn check_cas_cross_target_object_matcher_counterexamples_are_rejected() {
    assert!(!x86_locked_cmpxchg64(&[0x48, 0x0f, 0xb1, 0x17, 0x90]));
    assert!(!x86_locked_cmpxchg64(&[0xf0, 0x48, 0x0f, 0xb1, 0xd8]));
    assert!(!aarch64_exclusive_cas_loop(&bytes(&[
        0xc85f_ff3b,
        0xc818_ff3c,
        0xd65f_03c0,
    ])));
    assert!(!aarch64_exclusive_cas_loop(&bytes(&[
        0xc85f_ff3b,
        0xc818_ff3b,
        0xb5ff_ffd8,
    ])));
}

#[test]
fn volatile_memory_cross_target_objects_match_architecture_oracles() {
    check_volatile_memory_cross_target_objects_match_architecture_oracles();
}

#[test]
fn cas_cross_target_objects_match_architecture_oracles() {
    check_cas_cross_target_objects_match_architecture_oracles();
}

#[test]
fn cas_cross_target_object_matcher_counterexamples_are_rejected() {
    check_cas_cross_target_object_matcher_counterexamples_are_rejected();
}
