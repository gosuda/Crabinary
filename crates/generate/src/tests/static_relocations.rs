use object::read::{ObjectSection, ObjectSymbol as _, RelocationFlags, RelocationTarget};
use object::{Object, elf, macho, pe};

use super::{object_bytes, static_relocation_record};

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn first_relocation(bytes: &[u8], section_name: &str) -> object::read::Relocation {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(section_name))
        .expect("the static relocation section exists");
    let mut relocations = section.relocations();
    let (offset, relocation) = relocations.next().expect("the static relocation exists");
    assert_eq!(offset, 0);
    assert!(relocations.next().is_none());
    relocation
}

fn section_word(bytes: &[u8], section_name: &str) -> u64 {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(section_name))
        .expect("the static relocation section exists");
    let data = section.data().expect("the static relocation data exists");
    u64::from_le_bytes(
        data[..8]
            .try_into()
            .expect("the static relocation word exists"),
    )
}

fn relocation_symbol_name(bytes: &[u8], relocation: &object::read::Relocation) -> String {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the static relocation targets a symbol");
    };
    let symbol = object
        .symbol_by_index(index)
        .expect("the relocation target symbol parses");
    assert!(symbol.is_undefined());
    symbol
        .name()
        .expect("the target symbol has a name")
        .to_owned()
}

fn check_elf(triple: &str, relocation_type: elf::RelocationType) {
    let record = static_relocation_record(triple).expect("ELF static generation succeeds");
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the ELF object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(".data.rel.ro"))
        .expect("the ELF object has a relro data section");
    assert_eq!(
        section.flags(),
        object::SectionFlags::Elf {
            sh_type: elf::SHT_PROGBITS,
            sh_flags: elf::SHF_ALLOC | elf::SHF_WRITE,
        }
    );
    let relocation = first_relocation(&bytes, ".data.rel.ro");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::Elf {
            r_type: relocation_type,
        }
    );
    assert_eq!(relocation.addend(), 3);
    assert_eq!(relocation_symbol_name(&bytes, &relocation), "callee");
}

fn check_macho(triple: &str, relocation_type: macho::RelocationType) {
    let record = static_relocation_record(triple).expect("Mach-O static generation succeeds");
    let bytes = object_bytes(&record);
    let relocation = first_relocation(&bytes, "__const");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::MachO {
            r_type: relocation_type,
            r_pcrel: false,
            r_length: 3,
        }
    );
    assert_eq!(relocation.addend(), 0);
    assert_eq!(section_word(&bytes, "__const"), 3);
    assert_eq!(relocation_symbol_name(&bytes, &relocation), "_callee");
}

fn check_coff(triple: &str, relocation_type: pe::RelocationType) {
    let record = static_relocation_record(triple).expect("COFF static generation succeeds");
    let bytes = object_bytes(&record);
    let relocation = first_relocation(&bytes, ".rdata");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::Coff {
            typ: relocation_type,
        }
    );
    assert_eq!(relocation.addend(), 0);
    assert_eq!(section_word(&bytes, ".rdata"), 3);
    assert_eq!(relocation_symbol_name(&bytes, &relocation), "callee");
}

fn check_static_symbol_relocations_use_target_encodings() {
    check_elf(X86_64_LINUX, elf::R_X86_64_64);
    check_elf(AARCH64_LINUX, elf::R_AARCH64_ABS64);
    check_macho(X86_64_MACOS, macho::X86_64_RELOC_UNSIGNED);
    check_macho(AARCH64_MACOS, macho::ARM64_RELOC_UNSIGNED);
    check_coff(X86_64_WINDOWS, pe::IMAGE_REL_AMD64_ADDR64);
    check_coff(AARCH64_WINDOWS, pe::IMAGE_REL_ARM64_ADDR64);
}

#[test]
fn static_symbol_relocations_use_target_encodings() {
    check_static_symbol_relocations_use_target_encodings();
}
