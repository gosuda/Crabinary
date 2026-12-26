//! Atomic intrinsics. Every ordering uses the sequentially consistent x86-64
//! instructions, which are never weaker than the requested one.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AtomicRmwOp, InstBuilder, MemFlagsData, Type, Value};
use receipt::capability::capability_for_generate_construct;

use super::intrinsic::{Handler, Intrinsic};
use super::memory::Val;
use super::{Lowered, Lowerer, construct, register_type};

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("atomic_load", |lowerer, call| lowerer.atomic_load(call)),
    ("atomic_store", |lowerer, call| lowerer.atomic_store(call)),
    ("atomic_xchg", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Xchg)
    }),
    ("atomic_xadd", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Add)
    }),
    ("atomic_xsub", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Sub)
    }),
    ("atomic_and", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::And)
    }),
    ("atomic_nand", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Nand)
    }),
    ("atomic_or", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Or)
    }),
    ("atomic_xor", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Xor)
    }),
    ("atomic_max", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Smax)
    }),
    ("atomic_min", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Smin)
    }),
    ("atomic_umax", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Umax)
    }),
    ("atomic_umin", |lowerer, call| {
        lowerer.atomic_rmw(call, AtomicRmwOp::Umin)
    }),
    ("atomic_cxchg", |lowerer, call| {
        lowerer.compare_exchange(call)
    }),
    ("atomic_cxchgweak", |lowerer, call| {
        lowerer.compare_exchange(call)
    }),
    ("atomic_fence", |lowerer, _| Ok(lowerer.fence())),
    ("atomic_singlethreadfence", |lowerer, _| Ok(lowerer.fence())),
];

fn atomics() -> receipt::capability::Capability {
    capability_for_generate_construct("atomic")
}

fn atomic_type(ty: Type) -> Lowered<Type> {
    if ty.is_int() && ty.bits() <= 64 {
        Ok(ty)
    } else {
        Err(atomics())
    }
}

impl Lowerer<'_> {
    fn atomic_operand(&mut self, call: &Intrinsic<'_>, index: usize) -> Lowered<Value> {
        let value = self.scalar_argument(call, index)?;
        atomic_type(self.type_of(value))?;
        Ok(value)
    }

    fn atomic_load(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let ty = atomic_type(register_type(self.layout(call.dest)?)?)?;
        let value = self
            .builder
            .ins()
            .atomic_load(ty, MemFlagsData::new(), pointer);
        Ok(Val::Scalar(value))
    }

    fn atomic_store(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let value = self.atomic_operand(call, 1)?;
        self.builder
            .ins()
            .atomic_store(MemFlagsData::new(), value, pointer);
        Ok(Val::None)
    }

    fn atomic_rmw(&mut self, call: &Intrinsic<'_>, op: AtomicRmwOp) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let value = self.atomic_operand(call, 1)?;
        let ty = self.type_of(value);
        let previous = self
            .builder
            .ins()
            .atomic_rmw(ty, MemFlagsData::new(), op, pointer, value);
        Ok(Val::Scalar(previous))
    }

    fn compare_exchange(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let expected = self.atomic_operand(call, 1)?;
        let replacement = self.atomic_operand(call, 2)?;
        if self.type_of(expected) != self.type_of(replacement) {
            return Err(construct("atomic"));
        }
        let previous =
            self.builder
                .ins()
                .atomic_cas(MemFlagsData::new(), pointer, expected, replacement);
        let success = self.builder.ins().icmp(IntCC::Equal, previous, expected);
        Ok(Val::Pair(previous, success))
    }

    fn fence(&mut self) -> Val {
        self.builder.ins().fence();
        Val::None
    }
}
