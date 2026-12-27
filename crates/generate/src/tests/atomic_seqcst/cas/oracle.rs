use super::super::*;
use super::counterexamples::{
    aarch64_counterexample, aarch64_entry_clobber_counterexample,
    aarch64_input_clobber_counterexample, aarch64_result_clobber_counterexample,
    aarch64_retry_skip_counterexample, aarch64_return_clobber_counterexample, x86_counterexample,
    x86_result_clobber_counterexample,
};
use super::harness::{self, exact_cas, exact_signed_cas};

struct X86Shape {
    compare: &'static [u8],
    first_store: &'static [u8],
    bool_store: &'static [u8],
    first_return: &'static [u8],
    second_return: &'static [u8],
}

struct Aarch64OutputShape {
    extension: Option<u32>,
    compare: u32,
    cset: u32,
    first_store: u32,
    bool_store: u32,
    first_load: u32,
    second_load: u32,
}

fn x86_shape(width: u64) -> X86Shape {
    match width {
        8 => X86Shape {
            compare: &[0x40, 0x3a, 0xc6],
            first_store: &[0x88, 0x04, 0x24],
            bool_store: &[0x44, 0x88, 0x4c, 0x24, 0x01],
            first_return: &[0x48, 0x0f, 0xb6, 0x04, 0x24],
            second_return: &[0x48, 0x0f, 0xb6, 0x54, 0x24, 0x01],
        },
        16 => X86Shape {
            compare: &[0x66, 0x3b, 0xc6],
            first_store: &[0x66, 0x89, 0x04, 0x24],
            bool_store: &[0x44, 0x88, 0x4c, 0x24, 0x02],
            first_return: &[0x48, 0x0f, 0xb7, 0x04, 0x24],
            second_return: &[0x48, 0x0f, 0xb6, 0x54, 0x24, 0x02],
        },
        32 => X86Shape {
            compare: &[0x3b, 0xc6],
            first_store: &[0x89, 0x04, 0x24],
            bool_store: &[0x44, 0x88, 0x4c, 0x24, 0x04],
            first_return: &[0x8b, 0x04, 0x24],
            second_return: &[0x48, 0x0f, 0xb6, 0x54, 0x24, 0x04],
        },
        64 => X86Shape {
            compare: &[0x48, 0x3b, 0xc6],
            first_store: &[0x48, 0x89, 0x04, 0x24],
            bool_store: &[0x44, 0x88, 0x4c, 0x24, 0x08],
            first_return: &[0x48, 0x8b, 0x04, 0x24],
            second_return: &[0x48, 0x0f, 0xb6, 0x54, 0x24, 0x08],
        },
        _ => panic!("unsupported x86 cas proof width"),
    }
}

fn aarch64_output_shape(width: u64) -> Aarch64OutputShape {
    match width {
        8 => Aarch64OutputShape {
            extension: Some(0x5300_1f68),
            compare: 0x6b3a_011f,
            cset: 0x9a9f_17eb,
            first_store: 0x3800_03fb,
            bool_store: 0x3800_13eb,
            first_load: 0x3840_03e0,
            second_load: 0x3840_13e1,
        },
        16 => Aarch64OutputShape {
            extension: Some(0x5300_3f68),
            compare: 0x6b3a_211f,
            cset: 0x9a9f_17eb,
            first_store: 0x7800_03fb,
            bool_store: 0x3800_23eb,
            first_load: 0x7840_03e0,
            second_load: 0x3840_23e1,
        },
        32 => Aarch64OutputShape {
            extension: None,
            compare: 0x6b1a_037f,
            cset: 0x9a9f_17e9,
            first_store: 0xb800_03fb,
            bool_store: 0x3800_43e9,
            first_load: 0xb840_03e0,
            second_load: 0x3840_43e1,
        },
        64 => Aarch64OutputShape {
            extension: None,
            compare: 0xeb1a_037f,
            cset: 0x9a9f_17e9,
            first_store: 0xf800_03fb,
            bool_store: 0x3800_83e9,
            first_load: 0xf840_03e0,
            second_load: 0x3840_83e1,
        },
        _ => panic!("unsupported aarch64 cas proof width"),
    }
}

fn sequence_position(text: &[u8], sequence: &[u8], start: usize) -> Option<usize> {
    text.get(start..)?
        .windows(sequence.len())
        .position(|window| window == sequence)
        .map(|position| position + start)
}

fn assert_aarch64_cas_loop(text: &[u8], load_base: u32, store_base: u32, compare: u32, width: u64) {
    let words = harness::aarch64_words(text);
    let word_position = |expected: u32| words.iter().position(|word| *word == expected);
    let address_move = word_position(0xaa00_03f9);
    let expected_move = word_position(0xaa01_03fa);
    let replacement_move = word_position(0xaa02_03fc);
    let exact_load = load_base | 0x0000_033b;
    let exact_store = store_base | 0x0000_033c;
    let load = words.iter().position(|word| *word == exact_load);
    let compare_position = words.iter().position(|word| *word == compare);
    let mismatch_branch = word_position(0x5400_0061);
    let store = words.iter().position(|word| *word == exact_store);
    let retry = word_position(0xb5ff_ff98);
    let prologue = [
        0xa9bf_7bfd,
        0x9100_03fd,
        0xf81f_0ffc,
        0xa9bf_6ffa,
        0xa9bf_67f8,
        0xd100_43ff,
    ];
    let entry_ordered = prologue
        .iter()
        .enumerate()
        .all(|(index, expected)| words.get(index) == Some(expected));
    let inputs_ordered = match (address_move, expected_move, replacement_move, load) {
        (Some(address), Some(expected), Some(replacement), Some(load)) => {
            address == prologue.len()
                && expected == address + 1
                && replacement == expected + 1
                && load == replacement + 1
        }
        _ => false,
    };
    let loop_ordered = match (load, compare_position, mismatch_branch, store, retry) {
        (Some(load), Some(compare), Some(branch), Some(store), Some(retry)) => {
            compare == load + 1
                && branch == compare + 1
                && store == branch + 1
                && retry == store + 1
        }
        _ => false,
    };
    let output = aarch64_output_shape(width);
    let output_compare = retry.and_then(|retry| {
        let position = retry + 1 + usize::from(output.extension.is_some());
        (words.get(position) == Some(&output.compare)).then_some(position)
    });
    let output_ordered = output_compare.is_some_and(|compare_position| {
        let extension_ordered = match output.extension {
            Some(extension) => compare_position > 0 && words[compare_position - 1] == extension,
            None => true,
        };
        let mut cursor = compare_position + 1;
        let ordered_word = |expected: u32, cursor: &mut usize| {
            let matched = words.get(*cursor) == Some(&expected);
            *cursor += 1;
            matched
        };
        extension_ordered && words.get(cursor).is_some_and(|word| *word == output.cset) && {
            cursor += 1;
            ordered_word(output.first_store, &mut cursor)
                && ordered_word(output.bool_store, &mut cursor)
                && ordered_word(output.first_load, &mut cursor)
                && ordered_word(output.second_load, &mut cursor)
                && ordered_word(0x9100_43ff, &mut cursor)
                && ordered_word(0xa8c1_67f8, &mut cursor)
                && ordered_word(0xa8c1_6ffa, &mut cursor)
                && ordered_word(0xf841_07fc, &mut cursor)
                && ordered_word(0xa8c1_7bfd, &mut cursor)
                && ordered_word(0xd65f_03c0, &mut cursor)
                && cursor == words.len()
        }
    });
    assert!(
        entry_ordered && inputs_ordered && loop_ordered && output_ordered,
        "AArch64 {width}-bit strong SeqCst CAS does not pin entry, operand dataflow, the ordered exclusive compare-exchange loop, equality materialization, pair output bytes, or return bytes: {text:02x?}"
    );
}

fn x86_cas_cmpxchg_matches(text: &[u8], index: usize, width: u64) -> bool {
    let (prefix, opcode): (&[u8], u8) = match width {
        8 => (&[0xf0], 0xb0),
        16 => (&[0xf0, 0x66], 0xb1),
        32 => (&[0xf0], 0xb1),
        64 => (&[0xf0, 0x48], 0xb1),
        _ => unreachable!("the integer atomic widths are 8, 16, 32, or 64 bits"),
    };
    let Some(start) = index.checked_sub(prefix.len()) else {
        return false;
    };
    text.get(start..index) == Some(prefix)
        && text[index + 1] == opcode
        && text.get(index + 2) == Some(&0x17)
}

fn x86_cmpxchg_positions(text: &[u8], width: u64) -> Vec<usize> {
    (0..text.len().saturating_sub(2))
        .filter(|index| text[*index] == 0x0f && x86_cas_cmpxchg_matches(text, *index, width))
        .collect()
}

fn assert_x86_cas_shape(text: &[u8], width: u64) {
    let shape = x86_shape(width);
    let positions = x86_cmpxchg_positions(text, width);
    let cmpxchg = positions.first().copied();
    let expected_move = sequence_position(text, &[0x48, 0x89, 0xf0], 0);
    let compare_start = cmpxchg.map(|position| position + 3);
    let compare_and_setcc = compare_start.is_some_and(|start| {
        text.get(start..).is_some_and(|tail| {
            tail.starts_with(shape.compare)
                && tail[shape.compare.len()..].starts_with(&[0x41, 0x0f, 0x94, 0xc1])
        })
    });
    let output_bytes = [
        shape.first_store,
        shape.bool_store,
        shape.first_return,
        shape.second_return,
        &[0x48, 0x83, 0xc4, 0x10, 0x48, 0x89, 0xec, 0x5d, 0xc3],
    ]
    .concat();
    let outputs_contiguous = compare_start.is_some_and(|start| {
        let output_start = start + shape.compare.len() + 4;
        text.get(output_start..) == Some(output_bytes.as_slice())
    });
    let instruction_offset = match width {
        8 | 32 => 4,
        16 | 64 => 5,
        _ => unreachable!("the integer atomic widths are 8, 16, 32, or 64 bits"),
    };
    let entry_ordered = text.starts_with(&[0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xec, 0x10])
        && expected_move == Some(8);
    let operand_order = match (expected_move, cmpxchg) {
        (Some(expected), Some(cmpxchg)) => expected + instruction_offset == cmpxchg,
        _ => false,
    };
    let single = positions.len() == 1;
    let no_retry = cmpxchg.is_some_and(|position| !super::super::x86::retry_after(text, position));
    assert!(
        single
            && no_retry
            && entry_ordered
            && operand_order
            && compare_and_setcc
            && outputs_contiguous,
        "x86 {width}-bit strong SeqCst CAS does not pin expected/replacement dataflow, one lock cmpxchg, equality materialization, or pair output bytes: {text:02x?}"
    );
}

fn width_shapes() -> [(LayoutId, LayoutId, LayoutId, u32, u32, u32, u64); 4] {
    [
        (
            U8,
            I8,
            harness::U8_PAIR,
            0x085f_fc00,
            0x0818_fc00,
            0xeb3a_037f,
            8,
        ),
        (
            U16,
            I16,
            harness::U16_PAIR,
            0x485f_fc00,
            0x4818_fc00,
            0xeb3a_237f,
            16,
        ),
        (
            U32,
            I32,
            harness::U32_PAIR,
            0x885f_fc00,
            0x8818_fc00,
            0x6b1a_037f,
            32,
        ),
        (
            U64,
            I64,
            harness::U64_PAIR,
            0xc85f_fc00,
            0xc818_fc00,
            0xeb1a_037f,
            64,
        ),
    ]
}

fn check_width_shapes(signed: bool) {
    for (unsigned, signed_layout, pair_layout, load_base, store_base, compare, width) in
        width_shapes()
    {
        let value_layout = if signed { signed_layout } else { unsigned };
        let generate = if signed { exact_signed_cas } else { exact_cas };
        let x86 = generate(X86_64_LINUX, value_layout, pair_layout)
            .expect("x86 strong SeqCst CAS generation succeeds");
        assert_x86_cas_shape(&text(&x86), width);
        let aarch64 = generate(AARCH64_LINUX, value_layout, pair_layout)
            .expect("AArch64 strong SeqCst CAS generation succeeds");
        assert_aarch64_cas_loop(&text(&aarch64), load_base, store_base, compare, width);
    }
}

fn x86_shape_accepts(bytes: &[u8]) -> bool {
    std::panic::catch_unwind(|| assert_x86_cas_shape(bytes, 64)).is_ok()
}

fn aarch64_shape_accepts(bytes: &[u8]) -> bool {
    std::panic::catch_unwind(|| {
        assert_aarch64_cas_loop(bytes, 0xc85f_fc00, 0xc818_fc00, 0xeb1a_037f, 64);
    })
    .is_ok()
}

pub(super) fn check_cas_object_matcher_counterexamples_are_rejected() {
    let x86_cases = [
        ("missing-lock", x86_counterexample("4889f0480fb117")),
        (
            "wrong-modrm-replacement",
            x86_counterexample("4889f0f0480fb137"),
        ),
        (
            "rex-extended-replacement",
            x86_counterexample("4889f0f04c0fb117"),
        ),
        (
            "rex-extended-address",
            x86_counterexample("4889f0f0490fb117"),
        ),
        ("result-clobber", x86_result_clobber_counterexample()),
        (
            "zero-replacement",
            x86_counterexample("4831d24889f0f0480fb117"),
        ),
    ];
    let accepted_x86: Vec<_> = x86_cases
        .into_iter()
        .filter(|(_, bytes)| x86_shape_accepts(bytes))
        .map(|(name, _)| name)
        .collect();
    let aarch64_cases = [
        (
            "wrong-load-register",
            aarch64_counterexample(0xc85f_ff3a, 0xc818_ff3c, 0x9a9f_17e9),
        ),
        (
            "wrong-store-register",
            aarch64_counterexample(0xc85f_ff3b, 0xc818_ff3a, 0x9a9f_17e9),
        ),
        (
            "wrong-cset-register",
            aarch64_counterexample(0xc85f_ff3b, 0xc818_ff3c, 0x9a9f_17e8),
        ),
        ("retry-skips-load", aarch64_retry_skip_counterexample()),
        ("result-clobber", aarch64_result_clobber_counterexample()),
        ("input-clobber", aarch64_input_clobber_counterexample()),
        ("entry-clobber", aarch64_entry_clobber_counterexample()),
        ("return-clobber", aarch64_return_clobber_counterexample()),
    ];
    let accepted_aarch64: Vec<_> = aarch64_cases
        .into_iter()
        .filter(|(_, bytes)| aarch64_shape_accepts(bytes))
        .map(|(name, _)| name)
        .collect();
    assert!(
        accepted_x86.is_empty() && accepted_aarch64.is_empty(),
        "the object matchers accepted broken compare-exchange shapes, x86: {accepted_x86:?}, AArch64: {accepted_aarch64:?}"
    );
}

pub(super) fn check_exact_pointer_cas_matches_object_oracles() {
    let x86 = harness::exact_pointer_cas(X86_64_LINUX)
        .expect("x86 strong SeqCst pointer CAS generation succeeds");
    assert_x86_cas_shape(&text(&x86), 64);
    let aarch64 = harness::exact_pointer_cas(AARCH64_LINUX)
        .expect("AArch64 strong SeqCst pointer CAS generation succeeds");
    assert_aarch64_cas_loop(&text(&aarch64), 0xc85f_fc00, 0xc818_fc00, 0xeb1a_037f, 64);
}

pub(super) fn check_exact_cas_widths_match_object_oracles() {
    check_width_shapes(false);
}

pub(super) fn check_exact_signed_cas_widths_match_object_oracles() {
    check_width_shapes(true);
}
