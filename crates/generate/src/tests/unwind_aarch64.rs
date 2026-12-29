use gimli::{BaseAddresses, CieOrFde, EhFrame, LittleEndian, UnwindSection};
use object::read::{ObjectSection, RelocationFlags};
use object::{Object, elf};

use super::unwind::{
    build_instance, continue_passthrough_code, count_decoded_fdes, direct_cleanup_code,
};
use super::{AARCH64_ANDROID, AARCH64_LINUX, object_bytes};
use crate::SectionKind;
use crate::lower::{LandingKind, LandingSite, encode_lsda};

const ROWS: [&str; 2] = [AARCH64_LINUX, AARCH64_ANDROID];

fn eh_frame_relocation_types(bytes: &[u8]) -> Vec<elf::RelocationType> {
    let parsed = object::File::parse(bytes).expect("emitted ELF object parses");
    let section = parsed
        .section_by_name(".eh_frame")
        .expect("object carries .eh_frame");
    section
        .relocations()
        .filter_map(|(_, relocation)| match relocation.flags() {
            RelocationFlags::Elf { r_type } => Some(r_type),
            _ => None,
        })
        .collect()
}

fn assert_llvm_aarch64_unwind_shape(bytes: &[u8]) {
    let parsed = object::File::parse(bytes).expect("emitted ELF object parses");
    let types = eh_frame_relocation_types(bytes);
    assert_eq!(
        types
            .iter()
            .filter(|r_type| **r_type == elf::R_AARCH64_PREL32)
            .count(),
        1
    );
    assert_eq!(
        types
            .iter()
            .filter(|r_type| **r_type == elf::R_AARCH64_PREL64)
            .count(),
        2
    );
    let personality_ref = parsed
        .section_by_name(".data.rel.ro.rust_eh_personality")
        .expect("object carries indirect personality reference");
    assert!(personality_ref.relocations().any(|(_, relocation)| {
        relocation.flags()
            == RelocationFlags::Elf {
                r_type: elf::R_AARCH64_ABS64,
            }
    }));

    let section = parsed
        .section_by_name(".eh_frame")
        .expect("object carries .eh_frame");
    let eh_frame = EhFrame::new(section.data().expect(".eh_frame data reads"), LittleEndian);
    let bases = BaseAddresses::default().set_eh_frame(0);
    let mut entries = eh_frame.entries(&bases);
    let expected_data = gimli::DW_EH_PE_pcrel | gimli::DW_EH_PE_sdata8;
    let mut found_personality = false;
    while let Some(entry) = entries.next().expect("eh_frame entry decodes") {
        if let CieOrFde::Cie(cie) = entry
            && cie.personality_with_encoding().is_some()
        {
            assert_eq!(
                cie.fde_address_encoding(),
                Some(gimli::DW_EH_PE_pcrel | gimli::DW_EH_PE_sdata4)
            );
            assert_eq!(cie.lsda_encoding(), Some(expected_data));
            assert_eq!(
                cie.personality_with_encoding()
                    .map(|(encoding, _)| encoding),
                Some(gimli::DW_EH_PE_indirect | expected_data)
            );
            found_personality = true;
        }
    }
    assert!(found_personality);
}

fn read_uleb128(bytes: &[u8]) -> (u64, usize) {
    let mut value = 0_u64;
    let mut shift = 0;
    for (index, byte) in bytes.iter().copied().enumerate() {
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return (value, index + 1);
        }
        shift += 7;
    }
    panic!("truncated uleb128")
}

fn check_sdata8_type_table_entry_is_zeroed() {
    let bytes = encode_lsda(
        &[LandingSite {
            ret_addr: 129,
            lpad: 1,
            kind: LandingKind::Terminate,
        }],
        130,
        gimli::DW_EH_PE_sdata8,
    )
    .expect("synthetic LSDA encodes");
    assert_eq!((bytes[0], bytes[1]), (0xff, 0x9c));
    let (ttbase, ttbase_len) = read_uleb128(&bytes[2..]);
    let ttbase_end = 2 + ttbase_len + usize::try_from(ttbase).expect("ttbase fits usize");
    assert!(ttbase_end >= 8);
    assert!(ttbase_end <= bytes.len());
    assert!(
        bytes[ttbase_end - 8..ttbase_end]
            .iter()
            .all(|byte| *byte == 0)
    );
}

fn check_continue_rows() {
    for triple in ROWS {
        let record = build_instance(triple, "passthrough", continue_passthrough_code())
            .expect("AArch64 Continue pass-through lowers");
        assert!(
            record
                .sections()
                .iter()
                .any(|section| section.name == ".eh_frame")
        );
        assert!(
            !record
                .sections()
                .iter()
                .any(|section| section.name == ".gcc_except_table")
        );
        assert_eq!(count_decoded_fdes(&object_bytes(&record)), (1, 1));
    }
}

fn check_cleanup_rows() {
    for triple in ROWS {
        let record = build_instance(triple, "with_cleanup", direct_cleanup_code())
            .expect("AArch64 cleanup + terminate + resume lowers");
        let lsda = record
            .sections()
            .iter()
            .find(|section| section.name == ".gcc_except_table")
            .expect("LSDA section exists");
        assert_eq!(
            (lsda.bytes[0], lsda.bytes[1], lsda.bytes.len() % 8),
            (0xff, 0x9c, 0)
        );
        assert_eq!(lsda.kind, SectionKind::ReadOnlyData);
        let bytes = object_bytes(&record);
        assert_eq!(count_decoded_fdes(&bytes), (1, 1));
        assert_llvm_aarch64_unwind_shape(&bytes);
    }
}

#[test]
fn aarch64_lsda_reserves_an_sdata8_type_table_entry() {
    check_sdata8_type_table_entry_is_zeroed();
}

#[test]
fn aarch64_elf_continue_passthrough_emits_eh_frame_without_lsda() {
    check_continue_rows();
}

#[test]
fn aarch64_elf_cleanup_resume_matches_llvm_unwind_object_shape() {
    check_cleanup_rows();
}
