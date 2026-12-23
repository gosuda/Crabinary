//! The one constructor of [`InstanceBody`]: every reference resolves, every
//! call matches its ABI record, every assignment has one type and every jump
//! names a block.

mod code;
mod tables;
mod types;

use receipt::keys::Pin;

use crate::abi::{AbiId, AbiRecords};
use crate::body::SymbolId;
use crate::constant::{AllocId, ConstId};
use crate::layout::LayoutId;
use crate::mir::{BlockId, LocalId};
use crate::record::{InstanceBody, RawInstance};

/// Why an instance is rejected. Each variant names the offending index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// The instance was produced under another pin.
    Pin,
    /// A constant is unevaluated or an operand names no constant.
    UnresolvedConstant(Unresolved),
    /// A layout index is outside the layout table.
    Layout(LayoutId),
    /// An argument count differs from the ABI record.
    ArgumentCount {
        /// The count of the record.
        expected: usize,
        /// The count found.
        found: usize,
    },
    /// The types of an assignment, argument or return differ.
    TypeMismatch {
        /// The destination type.
        destination: LayoutId,
    },
    /// A jump names no block.
    Block(BlockId),
    /// A local index is outside the locals.
    Local(LocalId),
    /// A symbol index is outside the symbol table.
    Symbol(SymbolId),
    /// An ABI index is outside the ABI records.
    Abi(AbiId),
    /// A projection does not fit its base type.
    Projection(LayoutId),
    /// A variant index or aggregate does not fit its type.
    Variant(LayoutId),
    /// A source location names no file.
    File(u32),
    /// A relocation word is outside its allocation.
    Relocation(AllocId),
}

/// The constant that is not resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unresolved {
    /// An item the producer did not evaluate.
    Item(String),
    /// An operand index outside the constants.
    Constant(ConstId),
    /// A target allocation outside the allocations.
    Allocation(AllocId),
    /// A target symbol outside the symbols.
    Symbol(SymbolId),
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for VerifyError {}

/// Checks an instance produced under `pin`.
///
/// # Errors
///
/// The first rule that the instance breaks.
pub fn verify(raw: RawInstance, pin: &Pin) -> Result<(InstanceBody, AbiRecords), VerifyError> {
    if raw.pin != *pin {
        return Err(VerifyError::Pin);
    }
    tables::check(&raw.body, &raw.abis)?;
    if let Some(code) = raw.body.code() {
        code::check(&raw.body, &raw.abis, code)?;
    }
    Ok((InstanceBody::verified(raw.body), raw.abis))
}
