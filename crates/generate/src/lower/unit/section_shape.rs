use instance::body::Linkage;
use instance::constant::Allocation;

use crate::record::{ObjectFormat, SectionKind};

fn zero_initialized(memory: &Allocation) -> bool {
    memory.relocations.is_empty()
        && !memory.bytes.is_empty()
        && memory.bytes.iter().all(|byte| *byte == 0)
}

fn zero_data_linkage(linkage: Linkage, format: ObjectFormat) -> bool {
    match format.binary_format() {
        object::BinaryFormat::Elf | object::BinaryFormat::Coff => {
            matches!(linkage, Linkage::Internal | Linkage::External)
        }
        object::BinaryFormat::MachO => linkage == Linkage::Internal,
        _ => false,
    }
}

fn tls_section_shape(memory: &Allocation, format: ObjectFormat) -> (SectionKind, &'static str) {
    if zero_initialized(memory) && format.binary_format() != object::BinaryFormat::Coff {
        return (SectionKind::UninitializedTls, ".tbss");
    }
    let name = match format.binary_format() {
        object::BinaryFormat::Coff => ".tls$",
        _ => ".tdata",
    };
    (SectionKind::Tls, name)
}

pub(super) fn static_section_shape(
    thread_local: bool,
    memory: &Allocation,
    linkage: Linkage,
    custom_section: bool,
    format: ObjectFormat,
) -> (SectionKind, &'static str) {
    let relocated = !memory.relocations.is_empty();
    if thread_local {
        return tls_section_shape(memory, format);
    }
    if memory.mutable {
        if zero_data_linkage(linkage, format) && !custom_section && zero_initialized(memory) {
            return (SectionKind::UninitializedData, ".bss");
        }
        return (SectionKind::Data, ".data");
    }
    if relocated {
        let name = match format.binary_format() {
            object::BinaryFormat::Coff => ".rdata",
            _ => ".data.rel.ro",
        };
        return (SectionKind::ReadOnlyDataWithRel, name);
    }
    (
        SectionKind::ReadOnlyData,
        super::immutable_data_name(format),
    )
}
