//! `.eh_frame` and the GCC language-specific data area of one function
//! (S1 task 15).
//!
//! `rust_eh_personality` terminates on a call address that the call-site table
//! does not list, so a function with a landing pad lists every call site.

use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::isa::unwind::UnwindInfo;
use cranelift_codegen::{CompiledCode, MachExceptionHandler};
use gimli::constants::{
    DW_EH_PE_indirect, DW_EH_PE_omit, DW_EH_PE_pcrel, DW_EH_PE_sdata4, DW_EH_PE_udata4,
    DW_EH_PE_uleb128, DwEhPe,
};
use gimli::write::{
    Address, CommonInformationEntry, EhFrame, EndianVec, FrameDescriptionEntry, FrameTable,
    RelocationTarget, Writer,
};
use gimli::{LittleEndian, SectionId};

use crate::dwarf::{RelocWriter, offset, reloc_kind};
use crate::lower::{CATCH_TAG, Lowered, construct, unsupported};
use crate::object::ObjectBuilder;
use crate::record::{RelocKind, RelocationRecord, SectionKind, SymbolKind, SymbolLinkage};

const PCREL: DwEhPe = DwEhPe(DW_EH_PE_pcrel.0 | DW_EH_PE_sdata4.0);
const PERSONALITY: &str = "rust_eh_personality";
/// One action record (filter 1, no next) and a null four-byte type entry.
const CATCH_ALL: [u8; 6] = [1, 0, 0, 0, 0, 0];

/// One call site: the byte of its call instruction and its landing pad.
#[derive(Clone, Copy)]
struct CallSite {
    start: u32,
    landing: u32,
    catch: bool,
}

fn call_sites(compiled: &CompiledCode) -> Lowered<Vec<CallSite>> {
    compiled
        .buffer
        .call_sites()
        .map(|site| {
            let start = site.ret_addr.checked_sub(1).ok_or_else(unsupported)?;
            let (landing, catch) = handler(site.exception_handlers)?;
            Ok(CallSite {
                start,
                landing,
                catch,
            })
        })
        .collect()
}

fn handler(handlers: &[MachExceptionHandler]) -> Lowered<(u32, bool)> {
    match handlers {
        [] => Ok((0, false)),
        [MachExceptionHandler::Tag(tag, target)] => {
            Ok((target.as_offset(), tag.as_u32() == CATCH_TAG))
        }
        _ => Err(construct("unwind")),
    }
}

fn uleb(out: &mut EndianVec<LittleEndian>, value: u64) -> Lowered<()> {
    out.write_uleb128(value).map_err(|_| construct("unwind"))
}

fn call_site_table(sites: &[CallSite]) -> Lowered<Vec<u8>> {
    let mut table = EndianVec::new(LittleEndian);
    for site in sites {
        uleb(&mut table, u64::from(site.start))?;
        uleb(&mut table, 1)?;
        uleb(&mut table, u64::from(site.landing))?;
        uleb(&mut table, u64::from(site.catch))?;
    }
    Ok(table.into_vec())
}

/// The call-site table with its encoding byte and length.
fn call_site_section(sites: &[CallSite]) -> Lowered<Vec<u8>> {
    let table = call_site_table(sites)?;
    let mut out = EndianVec::new(LittleEndian);
    uleb(&mut out, table.len() as u64)?;
    let mut section = vec![DW_EH_PE_uleb128.0];
    section.extend_from_slice(out.slice());
    section.extend_from_slice(&table);
    Ok(section)
}

/// The LSDA: landing pads relative to the function start, call sites, and a
/// catch-all type table only when a pad catches.
fn lsda(sites: &[CallSite]) -> Lowered<Vec<u8>> {
    let section = call_site_section(sites)?;
    if sites.iter().any(|site| site.catch) {
        return catching_lsda(section);
    }
    let mut out = vec![DW_EH_PE_omit.0, DW_EH_PE_omit.0];
    out.extend(section);
    Ok(out)
}

fn catching_lsda(mut section: Vec<u8>) -> Lowered<Vec<u8>> {
    section.extend(CATCH_ALL);
    let mut length = EndianVec::new(LittleEndian);
    uleb(&mut length, section.len() as u64)?;
    let mut out = vec![DW_EH_PE_omit.0, DW_EH_PE_udata4.0];
    out.extend_from_slice(length.slice());
    out.extend(section);
    Ok(out)
}

fn frame_entries(
    isa: &dyn TargetIsa,
    compiled: &CompiledCode,
) -> Lowered<(CommonInformationEntry, FrameDescriptionEntry)> {
    let info = compiled
        .create_unwind_info(isa)
        .map_err(|_| construct("unwind"))?;
    let Some(UnwindInfo::SystemV(info)) = info else {
        return Err(construct("unwind"));
    };
    let mut cie = isa.create_systemv_cie().ok_or_else(unsupported)?;
    cie.fde_address_encoding = PCREL;
    Ok((cie, info.to_fde(symbol(0))))
}

/// Adds `.eh_frame`, and the LSDA and personality reference when a call has a
/// landing pad. `function` is the symbol at the first byte of the code.
pub(crate) fn append(
    object: &mut ObjectBuilder,
    isa: &dyn TargetIsa,
    compiled: &CompiledCode,
    function: usize,
) -> Lowered<()> {
    let (mut cie, mut fde) = frame_entries(isa, compiled)?;
    let sites = call_sites(compiled)?;
    let mut targets = vec![function];
    if sites.iter().any(|site| site.landing != 0) {
        targets.push(lsda_section(object, &sites)?);
        targets.push(personality(object));
        let indirect = DwEhPe(DW_EH_PE_indirect.0 | PCREL.0);
        cie.personality = Some((indirect, symbol(2)));
        cie.lsda_encoding = Some(PCREL);
        fde.lsda = Some(symbol(1));
    }
    let mut table = FrameTable::default();
    let cie = table.add_cie(cie);
    table.add_fde(cie, fde);
    frames(object, &table, &targets)
}

fn symbol(index: usize) -> Address {
    Address::Symbol {
        symbol: index,
        addend: 0,
    }
}

fn frames(object: &mut ObjectBuilder, table: &FrameTable, targets: &[usize]) -> Lowered<()> {
    let mut frame = EhFrame::from(RelocWriter::new());
    table
        .write_eh_frame(&mut frame)
        .map_err(|_| construct("unwind"))?;
    let writer: &RelocWriter = &frame.0;
    let section = object.section(
        SectionId::EhFrame.name().to_owned(),
        SectionKind::Unwind,
        8,
        writer.data.slice().to_vec(),
    );
    for relocation in &writer.relocations {
        let RelocationTarget::Symbol(index) = relocation.target else {
            return Err(construct("unwind"));
        };
        object.relocate(RelocationRecord {
            section,
            offset: offset(relocation)?,
            symbol: *targets.get(index).ok_or_else(unsupported)?,
            kind: reloc_kind(relocation)?,
            addend: relocation.addend,
        });
    }
    Ok(())
}

fn lsda_section(object: &mut ObjectBuilder, sites: &[CallSite]) -> Lowered<usize> {
    let section = object.section(
        ".gcc_except_table".to_owned(),
        SectionKind::ReadOnlyData,
        4,
        lsda(sites)?,
    );
    Ok(object.label(".Lcrabinary_lsda".to_owned(), section))
}

/// A writable pointer to the personality, so `.eh_frame` needs no dynamic
/// relocation in position-independent images.
fn personality(object: &mut ObjectBuilder) -> usize {
    let section = object.section(
        ".data.DW.ref.rust_eh_personality".to_owned(),
        SectionKind::Data,
        8,
        vec![0; 8],
    );
    let routine = object.import(PERSONALITY, SymbolKind::Function, SymbolLinkage::Import);
    object.relocate(RelocationRecord {
        section,
        offset: 0,
        symbol: routine,
        kind: RelocKind::Abs8,
        addend: 0,
    });
    object.label(".Lcrabinary_personality".to_owned(), section)
}
