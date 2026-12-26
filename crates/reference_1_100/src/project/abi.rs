//! Call ABI projection from the pinned reference to B5.

use rustc_abi::{CanonAbi, Reg as AbiReg, RegKind as AbiRegKind, X86Call};
use rustc_target::callconv::{
    ArgAbi as RefArgAbi, ArgExtension, CastTarget as RefCastTarget, FnAbi, IndirectMode,
    PassMode as RefPassMode, Uniform,
};

use instance::abi::{
    AbiId, AbiRecord, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind, promotions,
};
use instance::layout::Layout;

use super::Projection;
use super::error::ProjectError;

fn convention(conv: CanonAbi) -> Convention {
    match conv {
        CanonAbi::Rust => Convention::Rust,
        CanonAbi::RustCold => Convention::Cold,
        CanonAbi::RustPreserveNone => Convention::PreserveNone,
        CanonAbi::X86(X86Call::SysV64) => Convention::SysV64,
        CanonAbi::X86(X86Call::Win64) => Convention::Win64,
        _ => Convention::C,
    }
}

fn extension(ext: ArgExtension) -> Extension {
    match ext {
        ArgExtension::None => Extension::None,
        ArgExtension::Zext => Extension::Zero,
        ArgExtension::Sext => Extension::Sign,
    }
}

fn reg_kind(kind: AbiRegKind) -> RegKind {
    match kind {
        AbiRegKind::Integer => RegKind::Integer,
        AbiRegKind::Float => RegKind::Float,
        AbiRegKind::Vector { .. } => RegKind::Vector,
    }
}

fn reg(register: AbiReg) -> Reg {
    Reg {
        kind: reg_kind(register.kind),
        size: register.size.bytes(),
    }
}

fn uniform(unit: &Uniform) -> (Reg, u64, bool) {
    (reg(unit.unit), unit.total.bytes(), unit.is_consecutive)
}

fn cast_target(target: &RefCastTarget) -> CastTarget {
    let (rest, rest_size, rest_consecutive) = uniform(&target.rest);
    CastTarget {
        prefix: target.prefix.iter().copied().map(reg).collect(),
        rest_offset: target.rest_offset.map(rustc_abi::Size::bytes),
        rest,
        rest_size,
        rest_consecutive,
    }
}

fn stack_align(mode: IndirectMode, align: Option<rustc_abi::Align>) -> Option<u64> {
    match mode {
        IndirectMode::OnStack => Some(align.map_or(0, rustc_abi::Align::bytes)),
        IndirectMode::Pointer | IndirectMode::AmdgpuKernelArg => None,
    }
}

fn pass_mode(mode: &RefPassMode) -> PassMode {
    match mode {
        RefPassMode::Ignore => PassMode::Ignore,
        RefPassMode::Direct(attrs) => PassMode::Direct(extension(attrs.arg_ext)),
        RefPassMode::Pair(first, second) => {
            PassMode::Pair(extension(first.arg_ext), extension(second.arg_ext))
        }
        RefPassMode::Cast {
            cast,
            pad_i32_count,
        } => PassMode::Cast {
            pad_i32: *pad_i32_count > 0,
            cast: cast_target(cast),
        },
        RefPassMode::Indirect {
            attrs,
            meta_attrs,
            mode,
            ..
        } => PassMode::Indirect {
            stack_align: stack_align(*mode, attrs.pointee_align),
            unsized_meta: meta_attrs.is_some(),
        },
    }
}

impl<'tcx> Projection<'tcx> {
    /// Adds one reference ABI to `abis` and returns its index.
    pub(super) fn abi_id(
        &mut self,
        layouts: &mut Vec<Layout>,
        abis: &mut Vec<AbiRecord>,
        abi: &FnAbi<'tcx, rustc_middle::ty::Ty<'tcx>>,
    ) -> Result<AbiId, ProjectError> {
        let mut args = Vec::with_capacity(abi.args.len());
        for arg in &abi.args {
            args.push(self.arg_abi(layouts, arg, abi.conv)?);
        }
        let ret = self.arg_abi(layouts, &abi.ret, abi.conv)?;
        let fixed_count = if abi.c_variadic {
            abi.fixed_count
        } else {
            u32::try_from(args.len()).unwrap_or(u32::MAX)
        };
        let promoted = promotions(layouts, &args, fixed_count);
        let record = AbiRecord {
            convention: convention(abi.conv),
            args,
            ret,
            variadic: abi.c_variadic,
            fixed_count,
            promoted,
            can_unwind: abi.can_unwind,
        };
        if let Some(index) = abis.iter().position(|existing| *existing == record) {
            return Ok(AbiId(index.try_into().unwrap_or(u32::MAX)));
        }
        abis.push(record);
        Ok(AbiId((abis.len() - 1).try_into().unwrap_or(u32::MAX)))
    }

    fn arg_abi(
        &mut self,
        layouts: &mut Vec<Layout>,
        arg: &RefArgAbi<'tcx, rustc_middle::ty::Ty<'tcx>>,
        _conv: CanonAbi,
    ) -> Result<ArgAbi, ProjectError> {
        Ok(ArgAbi {
            layout: self.layout_id(layouts, arg.layout.ty)?,
            mode: pass_mode(&arg.mode),
        })
    }
}
