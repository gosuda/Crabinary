//! Mach-O custom section names.

/// The segment and section of a two-part Mach-O custom section name.
///
/// Mach-O stores each field in 16 bytes. A typed third field is a separate
/// section-type construct and is not part of this representation.
pub(crate) fn parse(name: &str) -> Option<(&str, &str)> {
    let (segment, section) = name.split_once(',')?;
    if section.contains(',') || !valid_field(segment) || !valid_field(section) {
        return None;
    }
    Some((segment, section))
}

fn valid_field(field: &str) -> bool {
    !field.is_empty() && field.len() <= 16 && !field.as_bytes().contains(&0)
}
