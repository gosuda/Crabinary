//! Block terminators: jumps, calls and unwinding.

use crate::abi::AbiId;
use crate::body::SymbolId;
use crate::layout::LayoutId;
use crate::mir::{BlockId, Operand, Place, SourceLoc};
use crate::wire::{wire_enum, wire_struct};

/// Boundary bits for atomic memory orderings, independent of compiler enum
/// layout: release is 1, acquire is 2, acquire-release is 3 and sequential
/// consistency is 7.
pub const ATOMIC_ORDERING_RELAXED: u128 = 0;
/// Release ordering.
pub const ATOMIC_ORDERING_RELEASE: u128 = 1;
/// Acquire ordering.
pub const ATOMIC_ORDERING_ACQUIRE: u128 = 2;
/// Acquire-release ordering.
pub const ATOMIC_ORDERING_ACQ_REL: u128 = 3;
/// Sequentially consistent ordering.
pub const ATOMIC_ORDERING_SEQ_CST: u128 = 7;

/// The final operation of a block and its source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminator {
    /// The source position.
    pub loc: SourceLoc,
    /// The operation.
    pub kind: TerminatorKind,
}

/// A terminator operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminatorKind {
    /// Jumps.
    Goto(BlockId),
    /// Jumps by the value of an integer.
    Switch {
        /// The tested value.
        value: Operand,
        /// The value and target of each case.
        cases: Vec<SwitchCase>,
        /// The target of every other value.
        otherwise: BlockId,
    },
    /// Returns local 0.
    Return,
    /// Never reached.
    Unreachable,
    /// Continues unwinding at the end of a cleanup.
    Resume,
    /// Calls the named non-returning, non-unwinding function, for example
    /// `panic_cannot_unwind`.
    Abort(SymbolId),
    /// Calls a function or intrinsic.
    Call {
        /// What is called.
        callee: Callee,
        /// The arguments, one per ABI argument.
        args: Vec<Operand>,
        /// Where the return value goes.
        destination: Place,
        /// The block after a return; `None` for a diverging call.
        target: Option<BlockId>,
        /// Where an unwind goes.
        unwind: UnwindAction,
    },
}

/// One case of a switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchCase {
    /// The raw bits of the value.
    pub value: u128,
    /// The target block.
    pub target: BlockId,
}

/// The target of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Callee {
    /// A named function.
    Direct {
        /// The function.
        symbol: SymbolId,
        /// The call signature.
        abi: AbiId,
    },
    /// A function pointer, including virtual calls.
    Indirect {
        /// The pointer.
        pointer: Operand,
        /// The call signature.
        abi: AbiId,
    },
    /// A compiler or platform intrinsic, without an ABI record.
    Intrinsic {
        /// The intrinsic name, for example `atomic_cxchg` or
        /// `llvm.x86.sse2.pause`.
        name: String,
        /// The type arguments.
        type_args: Vec<LayoutId>,
        /// The const arguments.
        const_args: Vec<u128>,
    },
}

/// What happens when a call unwinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnwindAction {
    /// The unwind leaves the function.
    Continue,
    /// The call never unwinds.
    Unreachable,
    /// Runs a cleanup block.
    Cleanup(BlockId),
    /// Calls the named abort function.
    Terminate(SymbolId),
}

wire_struct!(Terminator { loc, kind });
wire_struct!(SwitchCase { value, target });
wire_enum!(TerminatorKind {
    0 => Goto(target),
    1 => Switch { value, cases, otherwise },
    2 => Return,
    3 => Unreachable,
    4 => Resume,
    5 => Abort(function),
    6 => Call { callee, args, destination, target, unwind },
});
wire_enum!(Callee {
    0 => Direct { symbol, abi },
    1 => Indirect { pointer, abi },
    2 => Intrinsic { name, type_args, const_args },
});
wire_enum!(UnwindAction {
    0 => Continue,
    1 => Unreachable,
    2 => Cleanup(block),
    3 => Terminate(function),
});
