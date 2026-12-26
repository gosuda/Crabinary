//! Argument register-pressure accounting for aggregate ABI values.

use cranelift_codegen::ir::{AbiParam, Type, types};

use super::{CastPlan, Passing};

pub(super) const SYSV_X64_INTEGER_ARGUMENT_REGISTERS: u32 = 6;
pub(super) const SYSV_X64_FLOAT_ARGUMENT_REGISTERS: u32 = 8;
pub(super) const AARCH64_INTEGER_ARGUMENT_REGISTERS: u32 = 8;
pub(super) const AARCH64_FLOAT_ARGUMENT_REGISTERS: u32 = 8;

/// Forces a multi-piece uniform-word cast wholly to the stack on `AArch64` by
/// consuming the remaining integer argument registers explicitly.
pub(super) fn force_uniform_word_cast_stack(
    passing: &mut Passing,
    params: &mut Vec<AbiParam>,
    slots: &mut u32,
    capacity: u32,
    aarch64: bool,
) -> bool {
    if !aarch64 {
        return false;
    }
    let Passing::Cast(plan) = *passing else {
        return false;
    };
    let pieces = u32::try_from(plan.piece_count()).unwrap_or(u32::MAX);
    let contiguous = plan.pieces().enumerate().all(|(index, piece)| {
        u64::try_from(index)
            .ok()
            .and_then(|index| index.checked_mul(8))
            == Some(piece.offset)
    });
    if pieces != 2 || !contiguous || !plan.pieces().all(|piece| piece.ty == types::I64) {
        return false;
    }
    let remaining = capacity.saturating_sub(*slots);
    if pieces <= remaining {
        return false;
    }
    *passing = Passing::Cast(plan.with_register_padding(remaining));
    if remaining != 0 {
        let mut padded = Vec::with_capacity(params.len() + remaining as usize);
        padded.extend((0..remaining).map(|_| AbiParam::new(types::I64)));
        padded.append(params);
        *params = padded;
    }
    *slots = capacity;
    true
}

pub(super) fn wide_integer_boundary(
    passing: Passing,
    slots: &mut u32,
    float_slots: &mut u32,
    capacity: u32,
    float_capacity: u32,
    sysv_x86_64: bool,
    aarch64: bool,
    align_wide_integer: bool,
    spilled_wide_boundary: &mut bool,
) -> bool {
    let narrow_spilled = sysv_x86_64 && *spilled_wide_boundary;
    match passing {
        Passing::Ignore => false,
        Passing::One(types::I128) => {
            account_wide_integer(
                slots,
                capacity,
                sysv_x86_64,
                aarch64,
                align_wide_integer,
                spilled_wide_boundary,
            );
            false
        }
        Passing::One(ty) => account_scalar_boundary(
            ty,
            slots,
            float_slots,
            capacity,
            float_capacity,
            narrow_spilled,
        ),
        Passing::Pair(first, second) => pair_integer_boundary(
            first,
            second,
            slots,
            float_slots,
            capacity,
            float_capacity,
            narrow_spilled,
        ),
        Passing::Cast(plan) => cast_integer_boundary(
            plan,
            slots,
            float_slots,
            capacity,
            float_capacity,
            sysv_x86_64,
            narrow_spilled,
        ),
        Passing::Indirect { .. } => {
            account_narrow_integer(types::I64, slots, capacity, narrow_spilled)
        }
    }
}

fn cast_integer_boundary(
    plan: CastPlan,
    slots: &mut u32,
    float_slots: &mut u32,
    capacity: u32,
    float_capacity: u32,
    sysv_x86_64: bool,
    spilled_wide_boundary: bool,
) -> bool {
    if !sysv_x86_64 {
        return cast_non_sysv_boundary(
            plan,
            slots,
            float_slots,
            capacity,
            float_capacity,
            spilled_wide_boundary,
        );
    }
    let integer_pieces = count_pieces(plan, true);
    let float_pieces = count_pieces(plan, false);
    if (spilled_wide_boundary && integer_pieces > 0)
        || integer_pieces > capacity.saturating_sub(*slots)
        || float_pieces > float_capacity.saturating_sub(*float_slots)
    {
        return true;
    }
    *slots += integer_pieces;
    *float_slots += float_pieces;
    false
}

fn count_pieces(plan: CastPlan, integer: bool) -> u32 {
    plan.pieces().fold(0u32, |count, piece| {
        count
            + u32::from(if integer {
                piece.ty.is_int()
            } else {
                piece.ty.is_float()
            })
    })
}

fn cast_non_sysv_boundary(
    plan: CastPlan,
    slots: &mut u32,
    float_slots: &mut u32,
    capacity: u32,
    float_capacity: u32,
    spilled_wide_boundary: bool,
) -> bool {
    if plan.piece_count() == 1 {
        let mut boundary = false;
        for piece in plan.pieces() {
            boundary |= account_scalar_boundary(
                piece.ty,
                slots,
                float_slots,
                capacity,
                float_capacity,
                spilled_wide_boundary,
            );
        }
        return boundary;
    }
    let integer_pieces = count_pieces(plan, true);
    let float_pieces = count_pieces(plan, false);
    if integer_pieces > capacity.saturating_sub(*slots)
        || float_pieces > float_capacity.saturating_sub(*float_slots)
    {
        return true;
    }
    *slots += integer_pieces;
    *float_slots += float_pieces;
    false
}

fn account_wide_integer(
    slots: &mut u32,
    capacity: u32,
    sysv_x86_64: bool,
    aarch64: bool,
    align_wide_integer: bool,
    spilled_wide_boundary: &mut bool,
) {
    let available = capacity.saturating_sub(*slots);
    if sysv_x86_64 && available == 1 {
        *spilled_wide_boundary = true;
    } else if aarch64 {
        if available < 2 {
            *slots = capacity;
            return;
        }
        if align_wide_integer && *slots % 2 != 0 {
            *slots += 1;
        }
        if capacity.saturating_sub(*slots) < 2 {
            *slots = capacity;
        } else {
            *slots += 2;
        }
    } else if available >= 2 {
        *slots += 2;
    }
}

fn pair_integer_boundary(
    first: Type,
    second: Type,
    slots: &mut u32,
    float_slots: &mut u32,
    capacity: u32,
    float_capacity: u32,
    spilled_wide_boundary: bool,
) -> bool {
    let first_boundary = account_scalar_boundary(
        first,
        slots,
        float_slots,
        capacity,
        float_capacity,
        spilled_wide_boundary,
    );
    let second_boundary = account_scalar_boundary(
        second,
        slots,
        float_slots,
        capacity,
        float_capacity,
        spilled_wide_boundary,
    );
    first_boundary || second_boundary
}

fn account_scalar_boundary(
    ty: Type,
    slots: &mut u32,
    float_slots: &mut u32,
    capacity: u32,
    float_capacity: u32,
    spilled_wide_boundary: bool,
) -> bool {
    if ty.is_float() && *float_slots < float_capacity {
        *float_slots += 1;
    }
    account_narrow_integer(ty, slots, capacity, spilled_wide_boundary)
}

fn account_narrow_integer(
    ty: Type,
    slots: &mut u32,
    capacity: u32,
    spilled_wide_boundary: bool,
) -> bool {
    if !ty.is_int() || *slots >= capacity {
        return false;
    }
    if spilled_wide_boundary {
        return true;
    }
    *slots += 1;
    false
}
