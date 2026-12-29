use object::read::RelocationTarget;
use object::{Object, ObjectSection, ObjectSymbol as _};

pub(super) fn relocation_symbol_name<'a>(
    object: &object::File<'a>,
    relocation: &object::read::Relocation,
) -> &'a str {
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the Mach-O TLS relocation targets a symbol")
    };
    object
        .symbol_by_index(index)
        .expect("the relocation target symbol parses")
        .name()
        .expect("the relocation target symbol has a name")
}

fn section_evidence(
    object: &object::File<'_>,
    kind: object::SectionKind,
    segment: &str,
    name: &str,
) -> (object::read::SectionIndex, u64) {
    let section = object
        .sections()
        .find(|section| section.kind() == kind)
        .expect("the Mach-O TLS section exists");
    assert_eq!(section.segment_name(), Ok(Some(segment)));
    assert_eq!(section.name(), Ok(name));
    (section.index(), section.address())
}

pub(super) fn thread_data_evidence(object: &object::File<'_>) -> (object::read::SectionIndex, u64) {
    let evidence = section_evidence(object, object::SectionKind::Tls, "__DATA", "__thread_data");
    let section = object
        .section_by_index(evidence.0)
        .expect("the TLS data section parses");
    assert_eq!(
        section.data().expect("the TLS data section has data"),
        [1, 2, 3, 4]
    );
    evidence
}

pub(super) fn thread_vars_evidence(object: &object::File<'_>) -> (object::read::SectionIndex, u64) {
    let evidence = section_evidence(
        object,
        object::SectionKind::TlsVariables,
        "__DATA",
        "__thread_vars",
    );
    let section = object
        .section_by_index(evidence.0)
        .expect("the TLS variables section parses");
    assert_eq!(section.size(), 24);
    assert_eq!(
        section.data().expect("the TLS variables section has data"),
        [0; 24]
    );
    evidence
}
