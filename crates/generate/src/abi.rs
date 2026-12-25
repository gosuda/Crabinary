//! Call ABI records lowered to Cranelift signatures (S1 task 14).
//!
//! Values that are ignored, passed in one scalar register or passed in two
//! scalar registers have a lowering. Every other pass mode returns
//! `generate.unknown`.

use cranelift_codegen::ir::{AbiParam, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::layout::{LayoutTable, Repr};
use receipt::capability::capability_for_generate_construct;

use crate::lower::{Lowered, scalar_type, scalar_value_type, unsupported};

/// How one ABI value is passed in machine registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passing {
    /// The value is ignored.
    Ignore,
    /// The value occupies one scalar register.
    One(Type),
    /// The value occupies two scalar registers in order.
    Pair(Type, Type),
}

/// A call signature with the register passing shape of each record argument.
pub(crate) struct CallSignature {
    /// The Cranelift signature.
    pub signature: Signature,
    /// The register passing shape of each record argument.
    pub args: Vec<Passing>,
    /// The register passing shape of the return value.
    pub ret: Passing,
}

/// Lowers one ABI record.
pub(crate) fn lower(
    record: &AbiRecord,
    layouts: &LayoutTable,
    default_call_conv: CallConv,
) -> Lowered<CallSignature> {
    if record.variadic {
        return Err(capability_for_generate_construct("c-variadic-call"));
    }
    let mut signature = Signature::new(call_conv(record.convention, default_call_conv)?);
    let mut args = Vec::with_capacity(record.args.len());
    for arg in &record.args {
        let (passing, params) = register(arg, layouts)?;
        signature.params.extend(params);
        args.push(passing);
    }
    let (ret, returns) = register(&record.ret, layouts)?;
    signature.returns.extend(returns);
    Ok(CallSignature {
        signature,
        args,
        ret,
    })
}

fn call_conv(convention: Convention, default: CallConv) -> Lowered<CallConv> {
    match convention {
        Convention::Rust | Convention::C | Convention::Cold => Ok(default),
        Convention::SysV64 => Ok(CallConv::SystemV),
        Convention::Win64 => Ok(CallConv::WindowsFastcall),
        Convention::PreserveNone => Err(unsupported()),
    }
}

fn register(arg: &ArgAbi, layouts: &LayoutTable) -> Lowered<(Passing, Vec<AbiParam>)> {
    match arg.mode {
        PassMode::Ignore => Ok((Passing::Ignore, Vec::new())),
        PassMode::Direct(extension) => direct_register(arg, layouts, extension),
        PassMode::Pair(first_extension, second_extension) => {
            pair_register(arg, layouts, first_extension, second_extension)
        }
        PassMode::Cast { .. } | PassMode::Indirect { .. } => Err(unsupported()),
    }
}

fn direct_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    extension: Extension,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let ty = scalar_type(layout)?.ok_or_else(unsupported)?;
    let param = scalar_param(ty, extension);
    Ok((Passing::One(ty), vec![param]))
}

fn pair_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    first_extension: Extension,
    second_extension: Extension,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let Repr::ScalarPair(first, second) = layout.repr else {
        return Err(unsupported());
    };
    let first_ty = scalar_value_type(first)?;
    let second_ty = scalar_value_type(second)?;
    if first_ty == types::I128 || second_ty == types::I128 {
        return Err(unsupported());
    }
    let params = vec![
        scalar_param(first_ty, first_extension),
        scalar_param(second_ty, second_extension),
    ];
    Ok((Passing::Pair(first_ty, second_ty), params))
}

fn scalar_param(ty: Type, extension: Extension) -> AbiParam {
    let param = AbiParam::new(ty);
    match extension {
        Extension::Zero if ty.is_int() => param.uext(),
        Extension::Sign if ty.is_int() => param.sext(),
        Extension::None | Extension::Zero | Extension::Sign => param,
    }
}
