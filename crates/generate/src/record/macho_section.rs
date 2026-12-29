//! Mach-O custom section names and section flags.

use object::macho;

const TYPE_NAMES: &[(&str, u32)] = &[
    ("regular", type_flags(macho::S_REGULAR)),
    ("cstring_literals", type_flags(macho::S_CSTRING_LITERALS)),
    ("4byte_literals", type_flags(macho::S_4BYTE_LITERALS)),
    ("8byte_literals", type_flags(macho::S_8BYTE_LITERALS)),
    ("literal_pointers", type_flags(macho::S_LITERAL_POINTERS)),
    (
        "non_lazy_symbol_pointers",
        type_flags(macho::S_NON_LAZY_SYMBOL_POINTERS),
    ),
    (
        "lazy_symbol_pointers",
        type_flags(macho::S_LAZY_SYMBOL_POINTERS),
    ),
    ("symbol_stubs", type_flags(macho::S_SYMBOL_STUBS)),
    (
        "mod_init_funcs",
        type_flags(macho::S_MOD_INIT_FUNC_POINTERS),
    ),
    (
        "mod_term_funcs",
        type_flags(macho::S_MOD_TERM_FUNC_POINTERS),
    ),
    ("coalesced", type_flags(macho::S_COALESCED)),
    ("interposing", type_flags(macho::S_INTERPOSING)),
    ("16byte_literals", type_flags(macho::S_16BYTE_LITERALS)),
    (
        "thread_local_regular",
        type_flags(macho::S_THREAD_LOCAL_REGULAR),
    ),
    (
        "thread_local_zerofill",
        type_flags(macho::S_THREAD_LOCAL_ZEROFILL),
    ),
    (
        "thread_local_variables",
        type_flags(macho::S_THREAD_LOCAL_VARIABLES),
    ),
    (
        "thread_local_variable_pointers",
        type_flags(macho::S_THREAD_LOCAL_VARIABLE_POINTERS),
    ),
    (
        "thread_local_init_function_pointers",
        type_flags(macho::S_THREAD_LOCAL_INIT_FUNCTION_POINTERS),
    ),
];

const ATTRIBUTE_NAMES: &[(&str, u32)] = &[
    ("pure_instructions", macho::S_ATTR_PURE_INSTRUCTIONS.0),
    ("no_toc", macho::S_ATTR_NO_TOC.0),
    ("strip_static_syms", macho::S_ATTR_STRIP_STATIC_SYMS.0),
    ("no_dead_strip", macho::S_ATTR_NO_DEAD_STRIP.0),
    ("live_support", macho::S_ATTR_LIVE_SUPPORT.0),
    ("self_modifying_code", macho::S_ATTR_SELF_MODIFYING_CODE.0),
    ("debug", macho::S_ATTR_DEBUG.0),
    ("none", 0),
];

const PRECREATED_TYPE_NAMES: &[(&str, &str, u32)] = &[
    ("__TEXT", "__text", macho::S_ATTR_PURE_INSTRUCTIONS.0),
    (
        "__DATA",
        "__mod_init_func",
        type_flags(macho::S_MOD_INIT_FUNC_POINTERS),
    ),
    (
        "__DATA",
        "__mod_term_func",
        type_flags(macho::S_MOD_TERM_FUNC_POINTERS),
    ),
    ("__TEXT", "__cstring", type_flags(macho::S_CSTRING_LITERALS)),
    ("__TEXT", "__literal4", type_flags(macho::S_4BYTE_LITERALS)),
    ("__TEXT", "__literal8", type_flags(macho::S_8BYTE_LITERALS)),
    (
        "__TEXT",
        "__literal16",
        type_flags(macho::S_16BYTE_LITERALS),
    ),
    (
        "__TEXT",
        "__eh_frame",
        type_flags(macho::S_COALESCED)
            | macho::S_ATTR_NO_TOC.0
            | macho::S_ATTR_STRIP_STATIC_SYMS.0
            | macho::S_ATTR_LIVE_SUPPORT.0,
    ),
    (
        "__DATA",
        "__thread_data",
        type_flags(macho::S_THREAD_LOCAL_REGULAR),
    ),
    (
        "__DATA",
        "__thread_bss",
        type_flags(macho::S_THREAD_LOCAL_ZEROFILL),
    ),
    (
        "__DATA",
        "__thread_vars",
        type_flags(macho::S_THREAD_LOCAL_VARIABLES),
    ),
    (
        "__DATA",
        "__thread_init",
        type_flags(macho::S_THREAD_LOCAL_INIT_FUNCTION_POINTERS),
    ),
    (
        "__DATA",
        "__thread_ptr",
        type_flags(macho::S_THREAD_LOCAL_VARIABLE_POINTERS),
    ),
    (
        "__DATA",
        "__la_symbol_ptr",
        type_flags(macho::S_LAZY_SYMBOL_POINTERS),
    ),
    (
        "__DATA",
        "__nl_symbol_ptr",
        type_flags(macho::S_NON_LAZY_SYMBOL_POINTERS),
    ),
    ("__DATA", "__bss", type_flags(macho::S_ZEROFILL)),
    ("__DATA", "__common", type_flags(macho::S_ZEROFILL)),
    ("__LLVM", "__remarks", macho::S_ATTR_DEBUG.0),
    ("__LD", "__compact_unwind", macho::S_ATTR_DEBUG.0),
];

const PRECREATED_DWARF_NAMES: &[&str] = &[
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

/// A representable Mach-O custom section specifier.
pub(crate) struct MachOSectionName<'a> {
    pub(crate) segment: &'a str,
    pub(crate) section: &'a str,
    explicit_type: Option<(&'a str, u32)>,
}

impl MachOSectionName<'_> {
    pub(crate) fn explicit_flags(&self) -> Option<macho::SectionFlags> {
        self.explicit_type
            .map(|(_, flags)| macho::SectionFlags(flags))
    }

    /// The canonical specifier whose whitespace, attribute order, redundant
    /// regular type, and exactly matching name-implied type are normalized.
    pub(crate) fn canonical(&self) -> String {
        let base = format!("{},{}", self.segment, self.section);
        let Some((type_name, explicit)) = self.explicit_type else {
            return base;
        };
        let implied_or_regular = precreated_flags(self.segment, self.section).unwrap_or(0);
        if !unrepresentable_section(self.segment, self.section) && explicit == implied_or_regular {
            return base;
        }
        typed_specifier(&base, type_name, explicit)
    }
}

/// Parses a representable two-part or explicitly typed Mach-O custom section
/// specifier.
///
/// Mach-O stores the segment and section fields in 16 bytes after trimming
/// ASCII padding whitespace. Explicit types requiring indirect-symbol-table
/// construction or virtual zero-fill storage are rejected. Reserved structural
/// names are accepted only with the exact type and attributes that LLVM/Clang
/// pre-register for that name.
pub(crate) fn parse(name: &str) -> Option<MachOSectionName<'_>> {
    let fields = name.split(',').map(trim_field).collect::<Vec<_>>();
    if !(2..=4).contains(&fields.len()) {
        return None;
    }
    let segment = fields[0];
    let section = fields[1];
    if !valid_field(segment) || !valid_field(section) {
        return None;
    }
    let explicit_type = match fields.get(2).copied() {
        None => None,
        Some("") => return None,
        Some(type_name) => Some((
            type_name,
            parse_explicit_type(type_name, fields.get(3).copied())?,
        )),
    };
    let parsed = MachOSectionName {
        segment,
        section,
        explicit_type,
    };
    if valid_precreated_name(&parsed) {
        Some(parsed)
    } else {
        None
    }
}

/// The name-implied Mach-O section type and attributes when LLVM/Clang
/// pre-registers non-regular flags for `(segment, section)` and the untyped
/// name is representable.
pub(crate) fn implied_flags(segment: &str, section: &str) -> Option<macho::SectionFlags> {
    if unrepresentable_section(segment, section) {
        return None;
    }
    precreated_flags(segment, section)
        .filter(|flags| *flags != 0)
        .map(macho::SectionFlags)
}

fn parse_explicit_type(type_name: &str, attributes: Option<&str>) -> Option<u32> {
    let mut flags = lookup(TYPE_NAMES, type_name)?;
    if is_indirect_symbol_type(flags) || is_virtual_type(flags) {
        return None;
    }
    if let Some(attributes) = attributes {
        if attributes.is_empty() {
            return None;
        }
        for attribute in attributes
            .split('+')
            .map(trim_field)
            .filter(|attribute| !attribute.is_empty())
        {
            flags |= lookup(ATTRIBUTE_NAMES, attribute)?;
        }
    }
    Some(flags)
}

fn valid_precreated_name(parsed: &MachOSectionName<'_>) -> bool {
    let structural = unrepresentable_section(parsed.segment, parsed.section);
    let Some(implied) = precreated_flags(parsed.segment, parsed.section) else {
        return !structural;
    };
    match parsed.explicit_type {
        Some((_, explicit)) => explicit == implied,
        None => !structural,
    }
}

fn precreated_flags(segment: &str, section: &str) -> Option<u32> {
    if segment == "__DWARF" && PRECREATED_DWARF_NAMES.contains(&section) {
        return Some(macho::S_ATTR_DEBUG.0);
    }
    PRECREATED_TYPE_NAMES
        .iter()
        .find_map(|(name_segment, name_section, flags)| {
            ((*name_segment, *name_section) == (segment, section)).then_some(*flags)
        })
}

fn typed_specifier(base: &str, type_name: &str, flags: u32) -> String {
    let attributes = canonical_attributes(flags);
    if attributes.is_empty() {
        format!("{base},{type_name}")
    } else {
        format!("{base},{type_name},{attributes}")
    }
}

fn canonical_attributes(flags: u32) -> String {
    ATTRIBUTE_NAMES
        .iter()
        .filter_map(|(name, value)| {
            (*value != 0 && flags & macho::SECTION_ATTRIBUTES & value == *value).then_some(*name)
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn is_virtual_type(flags: u32) -> bool {
    matches!(
        flags & macho::SECTION_TYPE,
        value
            if value == type_flags(macho::S_ZEROFILL)
                || value == type_flags(macho::S_GB_ZEROFILL)
                || value == type_flags(macho::S_THREAD_LOCAL_ZEROFILL)
    )
}

fn is_indirect_symbol_type(flags: u32) -> bool {
    matches!(
        flags & macho::SECTION_TYPE,
        value
            if value == type_flags(macho::S_NON_LAZY_SYMBOL_POINTERS)
                || value == type_flags(macho::S_LAZY_SYMBOL_POINTERS)
                || value == type_flags(macho::S_SYMBOL_STUBS)
                || value == type_flags(macho::S_LAZY_DYLIB_SYMBOL_POINTERS)
                || value == type_flags(macho::S_THREAD_LOCAL_VARIABLE_POINTERS)
    )
}

fn lookup(table: &[(&str, u32)], name: &str) -> Option<u32> {
    table
        .iter()
        .find_map(|(candidate, value)| (*candidate == name).then_some(*value))
}

const fn type_flags(kind: macho::SectionType) -> u32 {
    kind.0 as u32
}

fn trim_field(field: &str) -> &str {
    field.trim_matches(|byte| matches!(byte, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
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
