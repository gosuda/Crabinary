//! Mach-O custom section names.

const UNMODELED_TYPE_NAMES: &[(&str, &str)] = &[
    ("__DATA", "__mod_init_func"),
    ("__DATA", "__mod_term_func"),
    ("__TEXT", "__cstring"),
    ("__TEXT", "__literal4"),
    ("__TEXT", "__literal8"),
    ("__TEXT", "__literal16"),
    ("__TEXT", "__eh_frame"),
    ("__DATA", "__thread_data"),
    ("__DATA", "__thread_bss"),
    ("__DATA", "__thread_vars"),
    ("__DATA", "__thread_init"),
    ("__DATA", "__thread_ptr"),
    ("__DATA", "__la_symbol_ptr"),
    ("__DATA", "__nl_symbol_ptr"),
    ("__DATA", "__bss"),
    ("__DATA", "__common"),
    ("__LLVM", "__remarks"),
    ("__LD", "__compact_unwind"),
];

const UNMODELED_DWARF_NAMES: &[&str] = &[
    "__debug_names",
    "__apple_names",
    "__apple_objc",
    "__apple_namespac",
    "__apple_types",
    "__swift_ast",
    "__debug_abbrev",
    "__debug_info",
    "__debug_line",
    "__debug_line_str",
    "__debug_frame",
    "__debug_pubnames",
    "__debug_pubtypes",
    "__debug_gnu_pubn",
    "__debug_gnu_pubt",
    "__debug_str",
    "__debug_str_offs",
    "__debug_addr",
    "__debug_loc",
    "__debug_loclists",
    "__debug_aranges",
    "__debug_ranges",
    "__debug_rnglists",
    "__debug_macinfo",
    "__debug_macro",
    "__debug_inlined",
    "__debug_cu_index",
    "__debug_tu_index",
];

/// The segment and section of a supported two-part Mach-O custom section name.
///
/// Mach-O stores each field in 16 bytes. A typed third field is a separate
/// section-type construct and is not part of this representation. Names that
/// clang/LLVM types through a pre-created standard section are unsupported
/// rather than silently emitted as regular sections.
pub(crate) fn parse_supported(name: &str) -> Option<(&str, &str)> {
    let names = parse(name)?;
    if has_unmodeled_type_name(names.0, names.1) {
        return None;
    }
    Some(names)
}

fn parse(name: &str) -> Option<(&str, &str)> {
    let (segment, section) = name.split_once(',')?;
    let segment = trim_field(segment);
    let section = trim_field(section);
    if section.contains(',') || !valid_field(segment) || !valid_field(section) {
        return None;
    }
    Some((segment, section))
}

fn trim_field(field: &str) -> &str {
    field.trim_matches(|byte| matches!(byte, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
}

fn valid_field(field: &str) -> bool {
    !field.is_empty() && field.len() <= 16 && !field.as_bytes().contains(&0)
}

fn has_unmodeled_type_name(segment: &str, section: &str) -> bool {
    UNMODELED_TYPE_NAMES.contains(&(segment, section))
        || (segment == "__DWARF" && UNMODELED_DWARF_NAMES.contains(&section))
}
