use instance::body::{Body, Linkage, Symbol, SymbolKind as BodySymbolKind, Visibility};

use super::{Lowered, unsupported};
use crate::record::{
    ObjectFormat, SectionRecord, SymbolKind, SymbolLinkage, SymbolRecord,
};

/// The record linkage of the defined symbol. Protected visibility has an object
/// representation only for ELF; other object formats use default external linkage.
fn linkage_of(body: &Body, format: ObjectFormat) -> SymbolLinkage {
    match body.linkage {
        Linkage::External => match body.visibility {
            Visibility::Hidden => SymbolLinkage::Hidden,
            Visibility::Protected if format.binary_format() == object::BinaryFormat::Elf => {
                SymbolLinkage::Protected
            }
            Visibility::Default | Visibility::Protected => SymbolLinkage::Export,
        },
        Linkage::Internal => SymbolLinkage::Local,
        Linkage::LinkOnceOdr | Linkage::WeakOdr | Linkage::LinkOnceAny | Linkage::WeakAny => {
            SymbolLinkage::Weak
        }
    }
}

fn imported_linkage(weak: bool) -> SymbolLinkage {
    if weak {
        SymbolLinkage::Weak
    } else {
        SymbolLinkage::Import
    }
}

pub(in crate::lower) fn imported_symbol_index(
    body: &Body,
    symbols: &mut Vec<SymbolRecord>,
    referenced: &Symbol,
) -> Lowered<usize> {
    let kind = match referenced.kind {
        BodySymbolKind::Function => SymbolKind::Function,
        BodySymbolKind::Data => SymbolKind::Data,
        BodySymbolKind::ThreadLocal => SymbolKind::Tls,
    };
    intern_symbol(body, symbols, referenced, kind)
}

pub(super) fn intern_symbol(
    body: &Body,
    symbols: &mut Vec<SymbolRecord>,
    referenced: &Symbol,
    kind: SymbolKind,
) -> Lowered<usize> {
    let linkage = imported_linkage(referenced.weak);
    if let Some(index) = symbols
        .iter()
        .position(|symbol| symbol.name == referenced.name)
    {
        let existing = &symbols[index];
        if existing.linkage == linkage && existing.kind == kind {
            return Ok(index);
        }
        if index == 0 && referenced.name == body.symbol && existing.kind == kind {
            return Ok(index);
        }
        return Err(unsupported());
    }
    symbols.push(SymbolRecord {
        name: referenced.name.clone(),
        kind,
        linkage,
        section: None,
        offset: 0,
        size: 0,
    });
    Ok(symbols.len() - 1)
}

pub(super) fn defined_symbol(
    body: &Body,
    kind: SymbolKind,
    section: &SectionRecord,
    format: ObjectFormat,
) -> Lowered<SymbolRecord> {
    Ok(SymbolRecord {
        name: body.symbol.clone(),
        kind,
        linkage: linkage_of(body, format),
        section: Some(0),
        offset: 0,
        size: u64::try_from(section.bytes.len()).map_err(|_| unsupported())?,
    })
}
