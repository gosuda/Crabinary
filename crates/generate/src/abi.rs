//! Call ABI records lowered to Cranelift signatures (S1 task 14).
//!
//! Only values that are ignored or passed in one scalar register have a
//! lowering. Every other pass mode returns `generate.unknown`.

use cranelift_codegen::ir::{AbiParam, Signature, Type};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::layout::LayoutTable;
use receipt::capability::capability_for_generate_construct;

use crate::lower::{Lowered, scalar_type, unsupported};

/// A call signature with the register type of each record argument.
pub(crate) struct CallSignature {
    /// The Cranelift signature.
    pub signature: Signature,
    /// The type of each record argument, or `None` for an ignored one.
    pub args: Vec<Option<Type>>,
    /// The type of the return value, or `None` when nothing is returned.
    pub ret: Option<Type>,
}

/// Lowers one ABI record.
pub(crate) fn lower(record: &AbiRecord, layouts: &LayoutTable) -> Lowered<CallSignature> {
    if record.variadic {
        return Err(capability_for_generate_construct("c-variadic-call"));
    }
    let mut signature = Signature::new(call_conv(record.convention)?);
    let mut args = Vec::with_capacity(record.args.len());
    for arg in &record.args {
        let param = register(arg, layouts)?;
        signature.params.extend(param);
        args.push(param.map(|param| param.value_type));
    }
    let ret = register(&record.ret, layouts)?;
    signature.returns.extend(ret);
    Ok(CallSignature {
        signature,
        args,
        ret: ret.map(|param| param.value_type),
    })
}

fn call_conv(convention: Convention) -> Lowered<CallConv> {
    match convention {
        Convention::Rust | Convention::C | Convention::Cold | Convention::SysV64 => {
            Ok(CallConv::SystemV)
        }
        Convention::PreserveNone | Convention::Win64 => {
            Err(capability_for_generate_construct("call"))
        }
    }
}

fn register(arg: &ArgAbi, layouts: &LayoutTable) -> Lowered<Option<AbiParam>> {
    let extension = match arg.mode {
        PassMode::Ignore => return Ok(None),
        PassMode::Direct(extension) => extension,
        PassMode::Pair(..) | PassMode::Cast { .. } | PassMode::Indirect { .. } => {
            return Err(capability_for_generate_construct("aggregate"));
        }
    };
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let ty = scalar_type(layout)?.ok_or_else(|| capability_for_generate_construct("aggregate"))?;
    let param = AbiParam::new(ty);
    Ok(Some(match extension {
        Extension::Zero if ty.is_int() => param.uext(),
        Extension::Sign if ty.is_int() => param.sext(),
        Extension::None | Extension::Zero | Extension::Sign => param,
    }))
}
