//! Call ABI projection from `rustc_target::callconv::FnAbi` to [`instance::abi::AbiRecord`].

use instance::abi::{
    AbiId, AbiRecord, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind, promotions,
};
use rustc_abi::{
    AddressSpace, Align, CanonAbi, Reg as AbiReg, RegKind as AbiRegKind, Size, X86Call,
};
use rustc_middle::ty::{self, Instance, Ty};
use rustc_target::callconv::{
    ArgAbi as TargetArgAbi, ArgExtension, CastTarget as TargetCastTarget, FnAbi, IndirectMode,
    PassMode as TargetPassMode,
};

use super::ProjectionError;
use super::layout::intern_layout;
use super::tables::BodyTables;

/// Queries and interns the call [`AbiRecord`] of a monomorphic function instance.
pub(super) fn intern_instance_abi<'tcx>(
    tables: &mut BodyTables<'tcx>,
    instance: Instance<'tcx>,
    extra_args: &'tcx ty::List<Ty<'tcx>>,
) -> Result<AbiId, ProjectionError> {
    let input = tables.typing_env.as_query_input((instance, extra_args));
    let fn_abi = tables
        .tcx
        .fn_abi_of_instance(input)
        .map_err(|err| ProjectionError::unknown(format!("instance ABI query failed: {err:?}")))?;
    let mut record = project_fn_abi(tables, fn_abi)?;
    if matches!(instance.def, ty::InstanceKind::Virtual(..))
        && let Some(receiver) = record.args.first_mut()
    {
        let thin_ptr = Ty::new_mut_ptr(tables.tcx, tables.tcx.types.unit);
        receiver.layout = intern_layout(tables, thin_ptr)?;
    }
    tables.intern_abi(record)
}

/// Queries and interns the call [`AbiRecord`] of a function pointer signature.
pub(super) fn intern_fn_ptr_abi<'tcx>(
    tables: &mut BodyTables<'tcx>,
    sig: ty::PolyFnSig<'tcx>,
    extra_args: &'tcx ty::List<Ty<'tcx>>,
) -> Result<AbiId, ProjectionError> {
    let input = tables.typing_env.as_query_input((sig, extra_args));
    let fn_abi = tables
        .tcx
        .fn_abi_of_fn_ptr(input)
        .map_err(|err| ProjectionError::unknown(format!("fn_ptr ABI query failed: {err:?}")))?;
    let record = project_fn_abi(tables, fn_abi)?;
    tables.intern_abi(record)
}

fn project_fn_abi<'tcx>(
    tables: &mut BodyTables<'tcx>,
    fn_abi: &FnAbi<'tcx, Ty<'tcx>>,
) -> Result<AbiRecord, ProjectionError> {
    let convention = project_convention(fn_abi.conv)?;
    let mut args = Vec::with_capacity(fn_abi.args.len());
    for arg in &fn_abi.args {
        args.push(project_arg_abi(tables, arg)?);
    }
    let total_args = u32::try_from(args.len())
        .map_err(|_| ProjectionError::unknown("ABI argument count overflow"))?;
    let fixed_count = if fn_abi.c_variadic {
        fn_abi.fixed_count
    } else {
        total_args
    };
    let ret = project_arg_abi(tables, &fn_abi.ret)?;
    let promoted = promotions(&tables.layouts, &args, fixed_count);
    Ok(AbiRecord {
        convention,
        args,
        ret,
        variadic: fn_abi.c_variadic,
        fixed_count,
        promoted,
        can_unwind: fn_abi.can_unwind,
    })
}

fn project_convention(conv: CanonAbi) -> Result<Convention, ProjectionError> {
    match conv {
        CanonAbi::Rust => Ok(Convention::Rust),
        CanonAbi::C | CanonAbi::Arm(_) => Ok(Convention::C),
        CanonAbi::RustCold => Ok(Convention::Cold),
        CanonAbi::RustPreserveNone => Ok(Convention::PreserveNone),
        CanonAbi::X86(X86Call::SysV64) => Ok(Convention::SysV64),
        CanonAbi::X86(X86Call::Win64) => Ok(Convention::Win64),
        other => Err(ProjectionError::unknown(format!(
            "unsupported canonical ABI {other:?}"
        ))),
    }
}

fn project_arg_abi<'tcx>(
    tables: &mut BodyTables<'tcx>,
    arg: &TargetArgAbi<'tcx, Ty<'tcx>>,
) -> Result<ArgAbi, ProjectionError> {
    let layout = intern_layout(tables, arg.layout.ty)?;
    let mode = project_pass_mode(&arg.mode, arg.layout.align.bytes())?;
    Ok(ArgAbi { layout, mode })
}

fn project_pass_mode(mode: &TargetPassMode, abi_align: u64) -> Result<PassMode, ProjectionError> {
    match mode {
        TargetPassMode::Ignore => Ok(PassMode::Ignore),
        TargetPassMode::Direct(attrs) => Ok(PassMode::Direct(project_extension(attrs.arg_ext))),
        TargetPassMode::Pair(first, second) => Ok(PassMode::Pair(
            project_extension(first.arg_ext),
            project_extension(second.arg_ext),
        )),
        TargetPassMode::Cast {
            pad_i32_count,
            cast,
        } => {
            if *pad_i32_count > 1 {
                return Err(ProjectionError::unknown(format!(
                    "unsupported pad_i32_count {pad_i32_count}"
                )));
            }
            Ok(PassMode::Cast {
                pad_i32: *pad_i32_count == 1,
                cast: project_cast_target(cast)?,
            })
        }
        TargetPassMode::Indirect {
            address_space: Some(space),
            ..
        } if *space != AddressSpace::ZERO => {
            Err(ProjectionError::unknown("non-default address space"))
        }
        TargetPassMode::Indirect {
            attrs,
            mode: indirect_mode,
            ..
        } => project_indirect_mode(attrs.pointee_align, abi_align, false, *indirect_mode),
        TargetPassMode::IndirectUnsized { attrs, .. } => {
            project_indirect_mode(attrs.pointee_align, abi_align, true, IndirectMode::Pointer)
        }
    }
}

fn project_indirect_mode(
    pointee_align: Option<Align>,
    abi_align: u64,
    unsized_meta: bool,
    mode: IndirectMode,
) -> Result<PassMode, ProjectionError> {
    let stack_align = match mode {
        IndirectMode::Pointer => None,
        IndirectMode::OnStack => Some(pointee_align.map_or(abi_align, Align::bytes)),
        IndirectMode::AmdgpuKernelArg => {
            return Err(ProjectionError::unknown(
                "AMDGPU kernel indirect argument has no B5 representation",
            ));
        }
    };
    Ok(PassMode::Indirect {
        stack_align,
        unsized_meta,
    })
}

fn project_extension(ext: ArgExtension) -> Extension {
    match ext {
        ArgExtension::None => Extension::None,
        ArgExtension::Zext => Extension::Zero,
        ArgExtension::Sext => Extension::Sign,
    }
}

fn project_cast_target(target: &TargetCastTarget) -> Result<CastTarget, ProjectionError> {
    let mut prefix = Vec::with_capacity(target.prefix.len());
    for &item in &target.prefix {
        prefix.push(project_reg(item)?);
    }
    let rest_offset = target.rest_offset.map(Size::bytes);
    Ok(CastTarget {
        prefix,
        rest_offset,
        rest: project_reg(target.rest.unit)?,
        rest_size: target.rest.total.bytes(),
        rest_consecutive: target.rest.is_consecutive,
    })
}

fn project_reg(reg: AbiReg) -> Result<Reg, ProjectionError> {
    let kind = match reg.kind {
        AbiRegKind::Integer => RegKind::Integer,
        AbiRegKind::Float => RegKind::Float,
        AbiRegKind::Vector { .. } => RegKind::Vector,
        AbiRegKind::PpcF128 => {
            return Err(ProjectionError::unknown(
                "powerpc f128 register has no B5 representation",
            ));
        }
    };
    Ok(Reg {
        kind,
        size: reg.size.bytes(),
    })
}
