//! Bounded scalar interpretations of `PassMode::Cast` memory values.

use cranelift_codegen::ir::{AbiParam, Type, types};
use instance::abi::{ArgAbi, CastTarget, Reg, RegKind};
use instance::layout::{LayoutId, LayoutTable, Repr, Tail};

use super::{Passing, unsupported};
use crate::lower::Lowered;

const CAST_PIECE_LIMIT: usize = 8;

/// One typed machine-word piece of a cast ABI value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CastPiece {
    /// The parameter or return type.
    pub ty: Type,
    /// The byte offset in the value memory representation.
    pub offset: u64,
}

/// A bounded scalar interpretation of `PassMode::Cast`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CastPlan {
    /// The memory layout behind the cast value.
    pub layout: LayoutId,
    /// Ordered ABI pieces; entries after the last piece are `None`.
    pieces: [Option<CastPiece>; CAST_PIECE_LIMIT],
    /// Synthetic integer parameters inserted before the pieces to exhaust
    /// integer argument registers for a whole-aggregate stack argument.
    register_padding: u32,
}

impl CastPlan {
    /// Iterates over the ordered ABI pieces.
    pub(crate) fn pieces(&self) -> impl Iterator<Item = CastPiece> + '_ {
        self.pieces.into_iter().flatten()
    }

    /// The number of machine values in the cast.
    pub(crate) fn piece_count(&self) -> usize {
        self.pieces().count()
    }

    /// The number of synthetic integer parameters before the pieces.
    pub(crate) fn register_padding(&self) -> u32 {
        self.register_padding
    }

    /// The end of the physical ABI representation in value memory.
    pub(crate) fn physical_size(&self) -> u64 {
        self.pieces()
            .map(|piece| piece.offset + u64::from(piece.ty.bytes()))
            .max()
            .unwrap_or(0)
    }

    /// The widest naturally aligned piece representation.
    pub(crate) fn piece_align(&self) -> u64 {
        self.pieces()
            .map(|piece| u64::from(piece.ty.bytes()))
            .max()
            .unwrap_or(1)
    }

    /// Returns this plan with synthetic integer parameters before the pieces.
    pub(crate) fn with_register_padding(mut self, count: u32) -> Self {
        self.register_padding = count;
        self
    }
}

pub(super) fn cast_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    pad_i32: bool,
    cast: &CastTarget,
    consecutive_float_casts: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    if pad_i32 {
        return Err(unsupported());
    }
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    if !matches!(layout.repr, Repr::Memory(Tail::Sized)) || layout.size == 0 {
        return Err(unsupported());
    }
    let plan = flatten_cast(arg.layout, cast, layout.size)?;
    if cast.rest_consecutive && !valid_consecutive_float_cast(cast, plan, consecutive_float_casts) {
        return Err(unsupported());
    }
    let params = plan.pieces().map(|piece| AbiParam::new(piece.ty)).collect();
    Ok((Passing::Cast(plan), params))
}

fn valid_consecutive_float_cast(
    cast: &CastTarget,
    plan: CastPlan,
    consecutive_float_casts: bool,
) -> bool {
    if !consecutive_float_casts
        || !cast.prefix.is_empty()
        || cast.rest.size == 0
        || cast.rest_size == 0
        || !cast.rest_size.is_multiple_of(cast.rest.size)
    {
        return false;
    }
    let expected = match cast.rest.size {
        4 => types::F32,
        8 => types::F64,
        _ => return false,
    };
    let count = plan.piece_count();
    (1..=4).contains(&count)
        && plan.pieces().enumerate().all(|(index, piece)| {
            piece.ty == expected && piece.offset == index as u64 * cast.rest.size
        })
}

fn flatten_cast(layout: LayoutId, cast: &CastTarget, layout_size: u64) -> Lowered<CastPlan> {
    let mut pieces = [None; CAST_PIECE_LIMIT];
    let mut count = 0usize;
    let prefix_end = flatten_prefix(cast, &mut pieces, &mut count)?;
    let (logical_end, physical_end) = flatten_rest(cast, prefix_end, &mut pieces, &mut count)?;
    if count == 0
        || logical_end > layout_size
        || (logical_end != layout_size && physical_end != layout_size)
    {
        return Err(unsupported());
    }
    Ok(CastPlan {
        layout,
        pieces,
        register_padding: 0,
    })
}

fn flatten_prefix(
    cast: &CastTarget,
    pieces: &mut [Option<CastPiece>; CAST_PIECE_LIMIT],
    count: &mut usize,
) -> Lowered<u64> {
    let mut cursor = 0u64;
    for reg in &cast.prefix {
        if reg.kind == RegKind::Vector
            || (reg.kind == RegKind::Integer && (!reg.size.is_power_of_two() || reg.size == 16))
        {
            return Err(unsupported());
        }
        cursor = aligned_cast_offset(cursor, reg)?;
        push_cast_piece(pieces, count, *reg, cursor)?;
        cursor = cursor.checked_add(reg.size).ok_or_else(unsupported)?;
    }
    Ok(cursor)
}

fn flatten_rest(
    cast: &CastTarget,
    prefix_end: u64,
    pieces: &mut [Option<CastPiece>; CAST_PIECE_LIMIT],
    count: &mut usize,
) -> Lowered<(u64, u64)> {
    if cast.rest_size == 0 {
        return Ok((prefix_end, prefix_end));
    }
    if cast.rest.size == 0 {
        return Err(unsupported());
    }
    let rest_start = cast_rest_start(cast, prefix_end)?;
    validate_nonpower_rest(cast, rest_start, prefix_end)?;
    validate_i128_rest(cast)?;
    validate_vector_rest(cast)?;
    let cursor = flatten_rest_pieces(cast, rest_start, pieces, count)?;
    let logical_end = checked_end(rest_start, cast.rest_size)?;
    Ok((logical_end, cursor))
}

fn flatten_rest_pieces(
    cast: &CastTarget,
    rest_start: u64,
    pieces: &mut [Option<CastPiece>; CAST_PIECE_LIMIT],
    count: &mut usize,
) -> Lowered<u64> {
    let mut cursor = rest_start;
    let mut remaining = cast.rest_size;
    while remaining > 0 {
        let piece_bytes = remaining.min(cast.rest.size);
        if !splittable_piece(cast.rest.kind, piece_bytes, cast.rest.size) {
            return Err(unsupported());
        }
        push_cast_piece(pieces, count, cast.rest, cursor)?;
        cursor = cursor.checked_add(cast.rest.size).ok_or_else(unsupported)?;
        remaining = remaining.saturating_sub(cast.rest.size);
    }
    Ok(cursor)
}

fn cast_rest_start(cast: &CastTarget, prefix_end: u64) -> Lowered<u64> {
    let rest_start = match cast.rest_offset {
        Some(offset) => offset,
        None => aligned_cast_offset(prefix_end, &cast.rest)?,
    };
    if rest_start < prefix_end {
        return Err(unsupported());
    }
    Ok(rest_start)
}

fn validate_nonpower_rest(cast: &CastTarget, rest_start: u64, prefix_end: u64) -> Lowered<()> {
    if !nonpower_integer_rest(cast) {
        return Ok(());
    }
    if !valid_nonpower_integer_rest(cast) || rest_start != prefix_end {
        return Err(unsupported());
    }
    Ok(())
}

fn validate_i128_rest(cast: &CastTarget) -> Lowered<()> {
    if cast.rest.kind != RegKind::Integer || cast.rest.size != 16 {
        return Ok(());
    }
    if cast.prefix.is_empty() && cast.rest_offset.is_none() && cast.rest_size == 16 {
        return Ok(());
    }
    Err(unsupported())
}

fn validate_vector_rest(cast: &CastTarget) -> Lowered<()> {
    if cast.rest.kind != RegKind::Vector {
        return Ok(());
    }
    if cast.prefix.is_empty()
        && cast.rest_offset.is_none()
        && cast.rest.size == 16
        && cast.rest_size == 16
    {
        return Ok(());
    }
    Err(unsupported())
}

fn splittable_piece(kind: RegKind, piece_bytes: u64, unit_size: u64) -> bool {
    piece_bytes == unit_size || kind == RegKind::Integer
}

fn nonpower_integer_rest(cast: &CastTarget) -> bool {
    cast.rest.kind == RegKind::Integer && !cast.rest.size.is_power_of_two()
}

fn valid_nonpower_integer_rest(cast: &CastTarget) -> bool {
    cast.rest_offset.is_none()
        && cast.rest.size <= 8
        && cast.rest_size == cast.rest.size
        && cast.prefix.iter().all(|reg| reg.size.is_power_of_two())
}

fn checked_end(start: u64, size: u64) -> Lowered<u64> {
    start.checked_add(size).ok_or_else(unsupported)
}

fn aligned_cast_offset(offset: u64, reg: &Reg) -> Lowered<u64> {
    let align = cast_offset_align(reg)?;
    let mask = align - 1;
    offset
        .checked_add(mask)
        .map(|value| value & !mask)
        .ok_or_else(unsupported)
}

fn cast_offset_align(reg: &Reg) -> Lowered<u64> {
    match (reg.kind, reg.size) {
        (RegKind::Integer, 1) => Ok(1),
        (RegKind::Integer, 2) => Ok(2),
        (RegKind::Integer, 3 | 4) => Ok(4),
        (RegKind::Integer, 5..=8) => Ok(8),
        (RegKind::Integer, 16) => Ok(16),
        (RegKind::Float | RegKind::Vector, size) if size.is_power_of_two() => Ok(size),
        (RegKind::Integer | RegKind::Float | RegKind::Vector, _) => Err(unsupported()),
    }
}

fn push_cast_piece(
    pieces: &mut [Option<CastPiece>; CAST_PIECE_LIMIT],
    count: &mut usize,
    reg: Reg,
    offset: u64,
) -> Lowered<()> {
    let ty = cast_piece_type(reg.kind, reg.size)?;
    let slot = pieces.get_mut(*count).ok_or_else(unsupported)?;
    *slot = Some(CastPiece { ty, offset });
    *count += 1;
    Ok(())
}

fn cast_piece_type(kind: RegKind, size: u64) -> Lowered<Type> {
    match (kind, size) {
        (RegKind::Integer, 1) => Ok(types::I8),
        (RegKind::Integer, 2) => Ok(types::I16),
        (RegKind::Integer, 3 | 4) => Ok(types::I32),
        (RegKind::Integer, 5..=8) => Ok(types::I64),
        (RegKind::Integer, 16) => Ok(types::I128),
        (RegKind::Float, 4) => Ok(types::F32),
        (RegKind::Float, 8) => Ok(types::F64),
        (RegKind::Vector, 16) => Ok(types::I8X16),
        (RegKind::Integer | RegKind::Float | RegKind::Vector, _) => Err(unsupported()),
    }
}
