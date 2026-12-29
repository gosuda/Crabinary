//! System V `.eh_frame` and `.gcc_except_table` LSDA emission for 64-bit Linux ELF targets (D18).

pub(crate) mod lsda;

use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::isa::unwind::UnwindInfo;
use cranelift_codegen::{CompiledCode, MachExceptionHandler};
use gimli::LittleEndian;
use gimli::write::{
    Address, EhFrame, EndianVec, FrameTable, RelocateWriter, Relocation as DwarfRelocation,
    RelocationTarget as DwarfRelocTarget,
};
use target_lexicon::Architecture;

use self::lsda::{LandingKind, LandingSite, encode_lsda};
use super::unit::symbol_index;
use super::{Lowered, unsupported};
use crate::record::{
    RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

const PERSONALITY_SYMBOL: &str = "rust_eh_personality";
const PERSONALITY_REF_SECTION: &str = ".data.rel.ro.rust_eh_personality";
const PERSONALITY_REF_SYMBOL: &str = "crab.dw.ref.rust_eh_personality";
const LSDA_SECTION: &str = ".gcc_except_table";
const LSDA_SYMBOL: &str = "crab.gcc_except_table";
const EH_FRAME_SECTION: &str = ".eh_frame";

#[derive(Clone)]
struct EhBuffer {
    writer: EndianVec<LittleEndian>,
    relocations: Vec<DwarfRelocation>,
}

impl EhBuffer {
    fn new() -> EhBuffer {
        EhBuffer {
            writer: EndianVec::new(LittleEndian),
            relocations: Vec::new(),
        }
    }
}

impl RelocateWriter for EhBuffer {
    type Writer = EndianVec<LittleEndian>;

    fn writer(&self) -> &Self::Writer {
        &self.writer
    }

    fn writer_mut(&mut self) -> &mut Self::Writer {
        &mut self.writer
    }

    fn relocate(&mut self, relocation: DwarfRelocation) {
        self.relocations.push(relocation);
    }
}

/// Appends `.eh_frame` and, when landing pads exist, `.gcc_except_table` and the indirect personality reference.
pub(super) fn append_function_unwind(
    isa: &dyn TargetIsa,
    compiled: &CompiledCode,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    let code_len = u64::try_from(compiled.code_buffer().len()).map_err(|_| unsupported())?;
    if code_len == 0 {
        return Ok(());
    }
    let Some(UnwindInfo::SystemV(systemv)) = compiled
        .create_unwind_info(isa)
        .map_err(|_| unsupported())?
    else {
        return Err(unsupported());
    };
    let sites = collect_landing_sites(compiled, code_len)?;
    let data_format = unwind_data_format(isa)?;
    let lsda_and_personality = if sites.is_empty() {
        None
    } else {
        let lsda_sym = append_lsda_section(&sites, code_len, data_format, sections, symbols)?;
        let pers_ref_sym = append_personality_ref(sections, symbols, relocations)?;
        Some((lsda_sym, pers_ref_sym))
    };
    append_eh_frame(
        isa,
        &systemv,
        lsda_and_personality,
        data_format,
        sections,
        relocations,
    )
}

fn unwind_data_format(isa: &dyn TargetIsa) -> Lowered<gimli::DwEhPe> {
    match isa.triple().architecture {
        Architecture::X86_64 => Ok(gimli::DW_EH_PE_sdata4),
        Architecture::Aarch64(_) => Ok(gimli::DW_EH_PE_sdata8),
        _ => Err(unsupported()),
    }
}

fn collect_landing_sites(compiled: &CompiledCode, code_len: u64) -> Lowered<Vec<LandingSite>> {
    let mut sites = Vec::new();
    for call_site in compiled.buffer.call_sites() {
        if call_site.exception_handlers.is_empty() {
            continue;
        }
        let ret_addr = u64::from(call_site.ret_addr);
        if ret_addr == 0 || ret_addr > code_len {
            return Err(unsupported());
        }
        let (lpad, kind) = decode_handler(call_site.exception_handlers, code_len)?;
        sites.push(LandingSite {
            ret_addr,
            lpad,
            kind,
        });
    }
    sites.sort_by_key(|site| site.ret_addr);
    Ok(sites)
}

fn decode_handler(handlers: &[MachExceptionHandler], code_len: u64) -> Lowered<(u64, LandingKind)> {
    let [handler] = handlers else {
        return Err(unsupported());
    };
    let (label, kind) = match *handler {
        MachExceptionHandler::Default(label) => (label, LandingKind::Cleanup),
        MachExceptionHandler::Tag(tag, label) if tag.as_u32() == 0 => {
            (label, LandingKind::Terminate)
        }
        MachExceptionHandler::Tag(tag, label) if tag.as_u32() == 1 => {
            (label, LandingKind::CatchAll)
        }
        MachExceptionHandler::Tag(_, _) | MachExceptionHandler::Context(_) => {
            return Err(unsupported());
        }
    };
    if !label.is_offset() {
        return Err(unsupported());
    }
    let lpad = u64::from(label.as_offset());
    if lpad == 0 || lpad >= code_len {
        return Err(unsupported());
    }
    Ok((lpad, kind))
}

fn append_lsda_section(
    sites: &[LandingSite],
    code_len: u64,
    data_format: gimli::DwEhPe,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
) -> Lowered<usize> {
    let bytes = encode_lsda(sites, code_len, data_format)?;
    let size = u64::try_from(bytes.len()).map_err(|_| unsupported())?;
    let sec_idx = sections.len();
    sections.push(SectionRecord {
        name: LSDA_SECTION.to_owned(),
        kind: SectionKind::ReadOnlyData,
        align: 4,
        bytes,
    });
    symbols.push(SymbolRecord {
        name: LSDA_SYMBOL.to_owned(),
        kind: SymbolKind::Data,
        linkage: SymbolLinkage::Local,
        section: Some(sec_idx),
        offset: 0,
        size,
    });
    Ok(symbols.len() - 1)
}

fn append_personality_ref(
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<usize> {
    let import_idx = symbol_index(symbols, PERSONALITY_SYMBOL)?;
    let sec_idx = sections.len();
    sections.push(SectionRecord {
        name: PERSONALITY_REF_SECTION.to_owned(),
        kind: SectionKind::ReadOnlyDataWithRel,
        align: 8,
        bytes: vec![0; 8],
    });
    symbols.push(SymbolRecord {
        name: PERSONALITY_REF_SYMBOL.to_owned(),
        kind: SymbolKind::Data,
        linkage: SymbolLinkage::Local,
        section: Some(sec_idx),
        offset: 0,
        size: 8,
    });
    relocations.push(RelocationRecord {
        section: sec_idx,
        offset: 0,
        symbol: import_idx,
        kind: RelocKind::Abs8,
        addend: 0,
    });
    Ok(symbols.len() - 1)
}

fn append_eh_frame(
    isa: &dyn TargetIsa,
    systemv: &cranelift_codegen::isa::unwind::systemv::UnwindInfo,
    lsda_and_personality: Option<(usize, usize)>,
    data_format: gimli::DwEhPe,
    sections: &mut Vec<SectionRecord>,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    let pcrel = gimli::DW_EH_PE_pcrel | gimli::DW_EH_PE_sdata4;
    let data_pcrel = gimli::DW_EH_PE_pcrel | data_format;
    let mut cie = isa.create_systemv_cie().ok_or_else(unsupported)?;
    cie.fde_address_encoding = pcrel;
    let mut fde = systemv.to_fde(Address::Symbol {
        symbol: 0,
        addend: 0,
    });
    if let Some((lsda_sym, pers_ref_sym)) = lsda_and_personality {
        cie.lsda_encoding = Some(data_pcrel);
        cie.personality = Some((
            gimli::DW_EH_PE_indirect | data_pcrel,
            Address::Symbol {
                symbol: pers_ref_sym,
                addend: 0,
            },
        ));
        fde.lsda = Some(Address::Symbol {
            symbol: lsda_sym,
            addend: 0,
        });
    }
    let mut table = FrameTable::default();
    let cie_id = table.add_cie(cie);
    table.add_fde(cie_id, fde);
    let mut eh_frame = EhFrame::from(EhBuffer::new());
    table
        .write_eh_frame(&mut eh_frame)
        .map_err(|_| unsupported())?;
    let sec_idx = sections.len();
    sections.push(SectionRecord {
        name: EH_FRAME_SECTION.to_owned(),
        kind: SectionKind::Unwind,
        align: 8,
        bytes: eh_frame.0.writer.slice().to_vec(),
    });
    append_eh_relocations(&eh_frame.0.relocations, sec_idx, relocations)
}

fn append_eh_relocations(
    eh_relocs: &[DwarfRelocation],
    section: usize,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    for reloc in eh_relocs {
        let DwarfRelocTarget::Symbol(symbol) = reloc.target else {
            return Err(unsupported());
        };
        let Some(pe) = reloc.eh_pe else {
            return Err(unsupported());
        };
        if pe.application() != gimli::DW_EH_PE_pcrel {
            return Err(unsupported());
        }
        let kind = match (reloc.size, pe.format()) {
            (4, gimli::DW_EH_PE_sdata4) => RelocKind::PcRel4,
            (8, gimli::DW_EH_PE_sdata8) => RelocKind::PcRel8,
            _ => return Err(unsupported()),
        };
        let offset = u64::try_from(reloc.offset).map_err(|_| unsupported())?;
        relocations.push(RelocationRecord {
            section,
            offset,
            symbol,
            kind,
            addend: reloc.addend,
        });
    }
    Ok(())
}
