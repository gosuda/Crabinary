//! Encode the local text symbol of each System V variadic call target.

use instance::body::{Body, SymbolId};

use super::super::unit::{TEXT_ALIGN, imported_symbol_index};
use super::super::{Lowered, unsupported};
use crate::record::{
    RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};
use crate::variadic::{Thunk, ThunkCallee};

/// A thunk tail-jumps without changing the original call's return address.
pub(in crate::lower) fn append_thunks(
    body: &Body,
    thunks: &[Thunk],
    (sections, symbols, relocations): (
        &mut Vec<SectionRecord>,
        &mut Vec<SymbolRecord>,
        &mut Vec<RelocationRecord>,
    ),
) -> Lowered<Vec<usize>> {
    let mut indices = Vec::with_capacity(thunks.len());
    for (index, thunk) in thunks.iter().enumerate() {
        let bytes = thunk.code();
        let size = u64::try_from(bytes.len()).map_err(|_| unsupported())?;
        let section = sections.len();
        sections.push(SectionRecord {
            name: ".text.variadic".to_owned(),
            kind: SectionKind::Text,
            align: TEXT_ALIGN,
            bytes,
        });
        if let ThunkCallee::Symbol(callee) = thunk.callee {
            let referenced = body.symbol_ref(SymbolId(callee)).ok_or_else(unsupported)?;
            let symbol = imported_symbol_index(body, symbols, referenced)?;
            relocations.push(RelocationRecord {
                section,
                offset: size - 4,
                symbol,
                kind: RelocKind::CallPltPcRel4,
                addend: -4,
            });
        }
        indices.push(symbols.len());
        symbols.push(SymbolRecord {
            name: format!("{}.variadic_{index}", body.symbol),
            kind: SymbolKind::Function,
            linkage: SymbolLinkage::Local,
            section: Some(section),
            offset: 0,
            size,
        });
    }
    Ok(indices)
}
