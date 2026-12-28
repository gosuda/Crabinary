//! Strategies for blocks, statements and terminators.

use crate::abi::AbiId;
use crate::body::SymbolId;
use crate::layout::LayoutId;
use crate::mir::{
    BinaryOp, Block, BlockId, CastKind, LocalId, Operand, Place, Projection, ProjectionKind,
    Rvalue, SourceLoc, Statement, StatementKind, UnaryOp,
};
use crate::terminator::{Callee, SwitchCase, Terminator, TerminatorKind, UnwindAction};
use proptest::collection::vec;
use proptest::option::of;
use proptest::prelude::*;
use proptest::sample::select;

use super::{const_id, id, name};

fn projection() -> impl Strategy<Value = Projection> {
    let constant = (any::<u64>(), any::<bool>())
        .prop_map(|(offset, from_end)| ProjectionKind::ConstantIndex { offset, from_end });
    let subslice = (any::<u64>(), any::<u64>(), any::<bool>())
        .prop_map(|(from, to, from_end)| ProjectionKind::Subslice { from, to, from_end });
    let kind = prop_oneof![
        Just(ProjectionKind::Deref),
        any::<u32>().prop_map(ProjectionKind::Field),
        id(LocalId).prop_map(ProjectionKind::Index),
        constant,
        subslice,
        any::<u32>().prop_map(ProjectionKind::Downcast),
    ];
    (kind, id(LayoutId)).prop_map(|(kind, layout)| Projection { kind, layout })
}

fn place() -> impl Strategy<Value = Place> {
    (id(LocalId), vec(projection(), 0..3))
        .prop_map(|(local, projection)| Place { local, projection })
}

fn operand() -> impl Strategy<Value = Operand> {
    prop_oneof![
        place().prop_map(Operand::Copy),
        place().prop_map(Operand::Move),
        const_id().prop_map(Operand::Constant),
    ]
}

fn cast_kind() -> impl Strategy<Value = CastKind> {
    select(vec![
        CastKind::IntToInt,
        CastKind::IntToFloat,
        CastKind::FloatToInt,
        CastKind::FloatToFloat,
        CastKind::PtrToPtr,
        CastKind::FnPtrToPtr,
        CastKind::PtrToAddress,
        CastKind::AddressToPtr,
        CastKind::Transmute,
    ])
}

fn binary_op() -> impl Strategy<Value = BinaryOp> {
    use BinaryOp as B;
    select(vec![
        B::Add,
        B::AddUnchecked,
        B::AddWithOverflow,
        B::Sub,
        B::SubUnchecked,
        B::SubWithOverflow,
        B::Mul,
        B::MulUnchecked,
        B::MulWithOverflow,
        B::Div,
        B::Rem,
        B::BitXor,
        B::BitAnd,
        B::BitOr,
        B::Shl,
        B::ShlUnchecked,
        B::Shr,
        B::ShrUnchecked,
        B::Eq,
        B::Lt,
        B::Le,
        B::Ne,
        B::Ge,
        B::Gt,
        B::Cmp,
        B::Offset,
    ])
}

fn value_rvalue() -> impl Strategy<Value = Rvalue> {
    let unary = select(vec![UnaryOp::Not, UnaryOp::Neg, UnaryOp::PtrMetadata]);
    prop_oneof![
        operand().prop_map(Rvalue::Use),
        (operand(), any::<u64>()).prop_map(|(value, count)| Rvalue::Repeat { value, count }),
        (cast_kind(), operand(), id(LayoutId)).prop_map(|(kind, operand, layout)| Rvalue::Cast {
            kind,
            operand,
            layout
        }),
        (binary_op(), operand(), operand()).prop_map(|(op, left, right)| Rvalue::Binary {
            op,
            left,
            right
        }),
        (unary, operand()).prop_map(|(op, operand)| Rvalue::Unary { op, operand }),
    ]
}

fn rvalue() -> impl Strategy<Value = Rvalue> {
    let aggregate = (any::<u32>(), of(any::<u32>()), vec(operand(), 0..3)).prop_map(
        |(variant, union_field, fields)| Rvalue::Aggregate {
            variant,
            union_field,
            fields,
        },
    );
    let wide_pointer =
        (operand(), operand()).prop_map(|(data, metadata)| Rvalue::WidePointer { data, metadata });
    prop_oneof![
        value_rvalue(),
        place().prop_map(Rvalue::AddressOf),
        id(SymbolId).prop_map(Rvalue::ThreadLocalAddress),
        place().prop_map(Rvalue::Discriminant),
        aggregate,
        wide_pointer,
    ]
}

fn loc() -> impl Strategy<Value = SourceLoc> {
    (any::<u32>(), any::<u32>(), any::<u32>()).prop_map(|(file, line, column)| SourceLoc {
        file,
        line,
        column,
    })
}

fn statement() -> impl Strategy<Value = Statement> {
    let kind = prop_oneof![
        (place(), rvalue()).prop_map(|(place, value)| StatementKind::Assign { place, value }),
        (place(), any::<u32>())
            .prop_map(|(place, variant)| StatementKind::SetDiscriminant { place, variant }),
        operand().prop_map(StatementKind::Assume),
        (operand(), operand(), operand()).prop_map(|(source, destination, count)| {
            StatementKind::CopyNonOverlapping {
                source,
                destination,
                count,
            }
        }),
    ];
    (loc(), kind).prop_map(|(loc, kind)| Statement { loc, kind })
}

fn callee() -> impl Strategy<Value = Callee> {
    let intrinsic = (name(), vec(id(LayoutId), 0..3), vec(any::<u128>(), 0..3)).prop_map(
        |(name, type_args, const_args)| Callee::Intrinsic {
            name,
            type_args,
            const_args,
        },
    );
    prop_oneof![
        (id(SymbolId), id(AbiId)).prop_map(|(symbol, abi)| Callee::Direct { symbol, abi }),
        (operand(), id(AbiId)).prop_map(|(pointer, abi)| Callee::Indirect { pointer, abi }),
        intrinsic,
    ]
}

fn call() -> impl Strategy<Value = TerminatorKind> {
    let unwind = prop_oneof![
        Just(UnwindAction::Continue),
        Just(UnwindAction::Unreachable),
        id(BlockId).prop_map(UnwindAction::Cleanup),
        id(SymbolId).prop_map(UnwindAction::Terminate),
    ];
    let args = vec(operand(), 0..3);
    (callee(), args, place(), of(id(BlockId)), unwind).prop_map(
        |(callee, args, destination, target, unwind)| TerminatorKind::Call {
            callee,
            args,
            destination,
            target,
            unwind,
        },
    )
}

fn terminator() -> impl Strategy<Value = Terminator> {
    let case =
        (any::<u128>(), id(BlockId)).prop_map(|(value, target)| SwitchCase { value, target });
    let switch = (operand(), vec(case, 0..3), id(BlockId)).prop_map(|(value, cases, otherwise)| {
        TerminatorKind::Switch {
            value,
            cases,
            otherwise,
        }
    });
    let kind = prop_oneof![
        id(BlockId).prop_map(TerminatorKind::Goto),
        switch,
        Just(TerminatorKind::Return),
        Just(TerminatorKind::Unreachable),
        Just(TerminatorKind::Resume),
        id(SymbolId).prop_map(TerminatorKind::Abort),
        call(),
    ];
    (loc(), kind).prop_map(|(loc, kind)| Terminator { loc, kind })
}

pub fn block() -> impl Strategy<Value = Block> {
    (vec(statement(), 0..3), terminator(), any::<bool>()).prop_map(
        |(statements, terminator, cleanup)| Block {
            statements,
            terminator,
            cleanup,
        },
    )
}
