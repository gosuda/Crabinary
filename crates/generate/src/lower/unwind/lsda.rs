//! `.gcc_except_table` LSDA encoding for Linux `x86-64` stack unwinding (D18).

use gimli::LittleEndian;
use gimli::write::{EndianVec, Writer};

use super::super::{Lowered, unsupported};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LandingKind {
    Cleanup,
    CatchAll,
    Terminate,
}

impl LandingKind {
    fn action_offset(self) -> u64 {
        match self {
            LandingKind::Cleanup => 0,
            LandingKind::CatchAll => 1,
            LandingKind::Terminate => 3,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LandingSite {
    pub(crate) ret_addr: u64,
    pub(crate) lpad: u64,
    pub(crate) kind: LandingKind,
}

pub(crate) fn encode_lsda(
    sites: &[LandingSite],
    code_len: u64,
    data_format: gimli::DwEhPe,
) -> Lowered<Vec<u8>> {
    let cs_bytes = encode_call_site_table(sites, code_len)?;
    let cs_len = u64::try_from(cs_bytes.len()).map_err(|_| unsupported())?;
    if sites.iter().all(|site| site.kind == LandingKind::Cleanup) {
        encode_cleanup_lsda(&cs_bytes, cs_len)
    } else {
        encode_ttype_lsda(&cs_bytes, cs_len, data_format)
    }
}

fn uleb128_len(mut value: u64) -> u64 {
    let mut len = 1;
    while value >= 0x80 {
        value >>= 7;
        len += 1;
    }
    len
}

fn data_width(data_format: gimli::DwEhPe) -> Lowered<u64> {
    match data_format {
        gimli::DW_EH_PE_sdata4 => Ok(4),
        gimli::DW_EH_PE_sdata8 => Ok(8),
        _ => Err(unsupported()),
    }
}

fn align_ttype_body(body_bytes: &mut Vec<u8>, width: u64) -> Lowered<u64> {
    let base_len = u64::try_from(body_bytes.len()).map_err(|_| unsupported())?;
    for pad in 0..16_u64 {
        let candidate = base_len.checked_add(pad + width).ok_or_else(unsupported)?;
        let total = (2 + uleb128_len(candidate))
            .checked_add(candidate + 4)
            .ok_or_else(unsupported)?;
        if total % width == 0 {
            let extra = usize::try_from(pad + width).map_err(|_| unsupported())?;
            body_bytes.resize(body_bytes.len() + extra, 0);
            return Ok(candidate);
        }
    }
    Err(unsupported())
}

fn push_bytes(out: &mut EndianVec<LittleEndian>, slice: &[u8]) -> Lowered<()> {
    out.write(slice).map_err(|_| unsupported())
}

fn push_uleb(out: &mut EndianVec<LittleEndian>, val: u64) -> Lowered<()> {
    out.write_uleb128(val).map_err(|_| unsupported())
}

fn encode_cleanup_lsda(cs_bytes: &[u8], cs_len: u64) -> Lowered<Vec<u8>> {
    let mut out = EndianVec::new(LittleEndian);
    let header = [
        gimli::DW_EH_PE_omit.0,
        gimli::DW_EH_PE_omit.0,
        gimli::DW_EH_PE_uleb128.0,
    ];
    push_bytes(&mut out, &header)?;
    push_uleb(&mut out, cs_len)?;
    push_bytes(&mut out, cs_bytes)?;
    Ok(out.into_vec())
}

fn build_ttype_body(
    cs_bytes: &[u8],
    cs_len: u64,
    data_format: gimli::DwEhPe,
) -> Lowered<(u64, Vec<u8>)> {
    let mut body = EndianVec::new(LittleEndian);
    push_bytes(&mut body, &[gimli::DW_EH_PE_uleb128.0])?;
    push_uleb(&mut body, cs_len)?;
    push_bytes(&mut body, cs_bytes)?;
    push_bytes(&mut body, &[0x01, 0x00, 0x7f, 0x00])?;
    let mut body_bytes = body.into_vec();
    let ttbase_off = align_ttype_body(&mut body_bytes, data_width(data_format)?)?;
    Ok((ttbase_off, body_bytes))
}

fn encode_ttype_lsda(cs_bytes: &[u8], cs_len: u64, data_format: gimli::DwEhPe) -> Lowered<Vec<u8>> {
    let (ttbase_off, body_bytes) = build_ttype_body(cs_bytes, cs_len, data_format)?;
    let ttype_enc = gimli::DW_EH_PE_indirect | gimli::DW_EH_PE_pcrel | data_format;
    let mut out = EndianVec::new(LittleEndian);
    push_bytes(&mut out, &[gimli::DW_EH_PE_omit.0, ttype_enc.0])?;
    push_uleb(&mut out, ttbase_off)?;
    push_bytes(&mut out, &body_bytes)?;
    push_bytes(&mut out, &[0; 4])?;
    Ok(out.into_vec())
}

fn encode_call_site_table(sites: &[LandingSite], code_len: u64) -> Lowered<Vec<u8>> {
    let mut table = EndianVec::new(LittleEndian);
    let mut cursor = 0_u64;
    for site in sites {
        let call_byte = site.ret_addr.checked_sub(1).ok_or_else(unsupported)?;
        if call_byte < cursor {
            return Err(unsupported());
        }
        if call_byte > cursor {
            write_cs_entry(&mut table, cursor, call_byte - cursor, 0, 0)?;
        }
        write_cs_entry(
            &mut table,
            call_byte,
            1,
            site.lpad,
            site.kind.action_offset(),
        )?;
        cursor = site.ret_addr;
    }
    if cursor < code_len {
        write_cs_entry(&mut table, cursor, code_len - cursor, 0, 0)?;
    }
    Ok(table.into_vec())
}

fn write_cs_entry(
    table: &mut EndianVec<LittleEndian>,
    start: u64,
    len: u64,
    lpad: u64,
    action: u64,
) -> Lowered<()> {
    push_uleb(table, start)?;
    push_uleb(table, len)?;
    push_uleb(table, lpad)?;
    push_uleb(table, action)
}
