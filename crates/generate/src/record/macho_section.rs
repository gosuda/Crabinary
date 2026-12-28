//! Mach-O custom section names and name-implied section flags.

use object::macho;

/// The trimmed segment and section of a representable two-part Mach-O custom section name.
///
/// Mach-O stores each field in 16 bytes after trimming the ASCII padding whitespace
/// accepted by Clang/LLVM (`' '`, `'\t'`, `'\n'`, `'\r'`, `'\x0b'`, `'\x0c'`). Names with
/// a typed third field or reserved structural Mach-O semantics outside custom code and
/// data sections are rejected so lowering and object emission return a typed refusal.
pub(crate) fn parse(name: &str) -> Option<(&str, &str)> {
    let (segment, section) = name.split_once(',')?;
    if section.contains(',') {
        return None;
    }
    let segment = trim_field(segment);
    let section = trim_field(section);
    if !valid_field(segment) || !valid_field(section) || unrepresentable_section(segment, section) {
        return None;
    }
    Some((segment, section))
}

/// The name-implied Mach-O section type and attributes when LLVM/Clang
/// pre-registers non-regular flags for `(segment, section)`.
pub(crate) fn implied_flags(segment: &str, section: &str) -> Option<macho::SectionFlags> {
    match segment {
        "__TEXT" => implied_text_flags(section),
        "__DATA" => implied_data_flags(section),
        _ => None,
    }
}

fn trim_field(field: &str) -> &str {
    field.trim_matches(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
}

fn implied_text_flags(section: &str) -> Option<macho::SectionFlags> {
    let flags = match section {
        "__text" => macho::S_REGULAR | macho::S_ATTR_PURE_INSTRUCTIONS,
        "__cstring" => macho::S_CSTRING_LITERALS.into(),
        "__literal4" => macho::S_4BYTE_LITERALS.into(),
        "__literal8" => macho::S_8BYTE_LITERALS.into(),
        "__literal16" => macho::S_16BYTE_LITERALS.into(),
        _ => return None,
    };
    Some(flags)
}

fn implied_data_flags(section: &str) -> Option<macho::SectionFlags> {
    let flags = match section {
        "__mod_init_func" => macho::S_MOD_INIT_FUNC_POINTERS.into(),
        "__mod_term_func" => macho::S_MOD_TERM_FUNC_POINTERS.into(),
        _ => return None,
    };
    Some(flags)
}

fn unrepresentable_section(segment: &str, section: &str) -> bool {
    match segment {
        "__DWARF" => true,
        "__TEXT" => section == "__eh_frame",
        "__LD" => section == "__compact_unwind",
        "__LLVM" => section == "__remarks",
        "__DATA" => unrepresentable_data_section(section),
        _ => false,
    }
}

fn unrepresentable_data_section(section: &str) -> bool {
    matches!(
        section,
        "__bss"
            | "__common"
            | "__la_symbol_ptr"
            | "__nl_symbol_ptr"
            | "__thread_data"
            | "__thread_bss"
            | "__thread_vars"
            | "__thread_init"
            | "__thread_ptr"
    )
}

fn valid_field(field: &str) -> bool {
    !field.is_empty() && field.len() <= 16 && !field.as_bytes().contains(&0)
}
