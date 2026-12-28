use object::{Architecture, BinaryFormat};

use super::{AARCH64_LINUX, AARCH64_MACOS, X86_64_LINUX, X86_64_MACOS, X86_64_WINDOWS};

pub(super) fn target_rows() -> [(&'static str, BinaryFormat, Architecture); 10] {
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
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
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
