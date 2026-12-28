use std::collections::BTreeMap;

use object::write::{
    Object, Relocation as ObjectRelocation, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionKind as ObjectSectionKind, Symbol as ObjectSymbol, SymbolFlags, SymbolId,
    SymbolKind as ObjectSymbolKind, SymbolScope, SymbolSection,
};

use super::RecordError;

pub(super) fn aarch64_refptr(
    object: &mut Object<'static>,
    source: SymbolId,
    refptrs: &mut BTreeMap<SymbolId, SymbolId>,
) -> Result<SymbolId, RecordError> {
    if let Some(stub) = refptrs.get(&source) {
        return Ok(*stub);
    }
    let section = object.add_section(
        Vec::new(),
        b".rdata$.refptr".to_vec(),
        ObjectSectionKind::ReadOnlyData,
    );
    object.append_section_data(section, &[0; 8], 8);
    object
        .add_relocation(
            section,
            ObjectRelocation {
                offset: 0,
                symbol: source,
                addend: 0,
                flags: RelocationFlags::Generic {
                    kind: RelocationKind::Absolute,
                    encoding: RelocationEncoding::Generic,
                    size: 64,
                },
            },
        )
        .map_err(RecordError::Relocation)?;
    let mut name = b".refptr.".to_vec();
    name.extend_from_slice(&object.symbol(source).name);
    let stub = object.add_symbol(ObjectSymbol {
        name,
        value: 0,
        size: 8,
        kind: ObjectSymbolKind::Data,
        scope: SymbolScope::Compilation,
        weak: false,
        section: SymbolSection::Section(section),
        flags: SymbolFlags::None,
    });
    refptrs.insert(source, stub);
    Ok(stub)
}
