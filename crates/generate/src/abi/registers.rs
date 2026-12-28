//! Argument register-pressure accounting for aggregate ABI values.

use cranelift_codegen::ir::{AbiParam, Type, types};

use super::{CastPlan, Passing};

pub(super) const SYSV_X64_INTEGER_ARGUMENT_REGISTERS: u32 = 6;
pub(super) const SYSV_X64_FLOAT_ARGUMENT_REGISTERS: u32 = 8;
pub(super) const AARCH64_INTEGER_ARGUMENT_REGISTERS: u32 = 8;
pub(super) const AARCH64_FLOAT_ARGUMENT_REGISTERS: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IntegerRegisterAbi {
    X86_64SysV,
    Aarch64Aligned,
    Aarch64Unaligned,
    Aarch64Windows,
    Other,
}

impl IntegerRegisterAbi {
    fn sysv_x86_64(self) -> bool {
        self == Self::X86_64SysV
    }

    fn aarch64(self) -> bool {
        matches!(
            self,
            Self::Aarch64Aligned | Self::Aarch64Unaligned | Self::Aarch64Windows
        )
    }

    fn align_wide_integer(self) -> bool {
        matches!(self, Self::Aarch64Aligned | Self::Aarch64Windows)
    }

    fn windows_fastcall(self) -> bool {
        self == Self::Aarch64Windows
    }
}

pub(super) struct ArgumentRegisterState {
    pub integer_slots: u32,
    pub float_slots: u32,
    pub integer_capacity: u32,
    pub float_capacity: u32,
    pub integer_abi: IntegerRegisterAbi,
    pub spilled_wide_boundary: bool,
    pub windows_wide_spill_padding: u32,
}

/// Forces a multi-piece uniform-word cast wholly to the stack on `AArch64` by
/// consuming the remaining integer argument registers explicitly.
pub(super) fn force_uniform_word_cast_stack(
    passing: &mut Passing,
    params: &mut Vec<AbiParam>,
    state: &mut ArgumentRegisterState,
) -> bool {
    if !state.integer_abi.aarch64() {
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
    let remaining = state
        .integer_capacity
        .saturating_sub(state.integer_slots)
        .saturating_add(state.windows_wide_spill_padding);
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
    state.integer_slots = state.integer_capacity;
    state.windows_wide_spill_padding = 0;
    true
}

fn consumes_integer_before_forced_cast(passing: Passing, state: &ArgumentRegisterState) -> bool {
    if state.windows_wide_spill_padding == 0 {
        return false;
    }
    match passing {
        Passing::One(ty) | Passing::Promoted { to: ty, .. } => ty != types::I128 && ty.is_int(),
        Passing::Pair(first, second) => first.is_int() || second.is_int(),
        Passing::Cast(plan) => plan.pieces().any(|piece| piece.ty.is_int()),
        Passing::Indirect { .. } => true,
        Passing::Ignore | Passing::StackArgument { .. } => false,
    }
}

pub(super) fn wide_integer_boundary(passing: Passing, state: &mut ArgumentRegisterState) -> bool {
    if single_i128_cast(passing) {
        account_wide_integer(state);
        return false;
    }
    if consumes_integer_before_forced_cast(passing, state) {
        return true;
    }
    let sysv_x86_64 = state.integer_abi.sysv_x86_64();
    let narrow_spilled = sysv_x86_64 && state.spilled_wide_boundary;
    let slots = &mut state.integer_slots;
    let float_slots = &mut state.float_slots;
    let capacity = state.integer_capacity;
    let float_capacity = state.float_capacity;
    match passing {
        Passing::One(types::I128) => {
            account_wide_integer(state);
            false
        }
        Passing::One(ty) | Passing::Promoted { to: ty, .. } => account_scalar_boundary(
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
        Passing::Ignore | Passing::StackArgument { .. } => false,
    }
}

fn single_i128_cast(passing: Passing) -> bool {
    let Passing::Cast(plan) = passing else {
        return false;
    };
    let mut pieces = plan.pieces();
    pieces.next().is_some_and(|piece| piece.ty == types::I128) && pieces.next().is_none()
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
                piece.ty.is_float() || piece.ty.is_vector()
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

fn record_wide_spill(state: &mut ArgumentRegisterState, physical_remaining: u32) {
    if state.integer_abi.windows_fastcall() {
        state.windows_wide_spill_padding = state.windows_wide_spill_padding.max(physical_remaining);
    }
    state.integer_slots = state.integer_capacity;
}

fn account_wide_integer(state: &mut ArgumentRegisterState) {
    let available = state.integer_capacity.saturating_sub(state.integer_slots);
    if state.integer_abi.sysv_x86_64() && available == 1 {
        state.spilled_wide_boundary = true;
    } else if state.integer_abi.aarch64() {
        if available < 2 {
            record_wide_spill(state, available);
            return;
        }
        if state.integer_abi.align_wide_integer() && state.integer_slots % 2 != 0 {
            state.integer_slots += 1;
        }
        let remaining = state.integer_capacity.saturating_sub(state.integer_slots);
        if remaining < 2 {
            record_wide_spill(state, remaining);
        } else {
            state.integer_slots += 2;
        }
    } else if available >= 2 {
        state.integer_slots += 2;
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
    if (ty.is_float() || ty.is_vector()) && *float_slots < float_capacity {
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
