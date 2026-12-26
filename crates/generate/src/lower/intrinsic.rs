//! Intrinsic calls. An intrinsic without a lowering is a capability miss,
//! never a run-time trap (D45).

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::layout::{Layout, LayoutId};
use instance::mir::{BinaryOp, Operand};
use receipt::capability::{Capability, capability_for_generate_construct};

use super::call::CallTerm;
use super::memory::{Val, Wide};
use super::place::deref_value;
use super::{Lowered, Lowerer, atomic, float, pointer, unsupported, vector};

/// One intrinsic call: its type arguments, operands and result layout.
pub(super) struct Intrinsic<'t> {
    pub(super) name: &'t str,
    pub(super) type_args: &'t [LayoutId],
    pub(super) args: &'t [Operand],
    pub(super) dest: LayoutId,
}

pub(super) type Handler = fn(&mut Lowerer<'_>, &Intrinsic<'_>) -> Lowered<Val>;

/// Intrinsics that are MIR binary operators.
const BINARY: &[(&str, BinaryOp)] = &[
    ("wrapping_add", BinaryOp::Add),
    ("wrapping_sub", BinaryOp::Sub),
    ("wrapping_mul", BinaryOp::Mul),
    ("unchecked_add", BinaryOp::AddUnchecked),
    ("unchecked_sub", BinaryOp::SubUnchecked),
    ("unchecked_mul", BinaryOp::MulUnchecked),
    ("unchecked_div", BinaryOp::Div),
    ("exact_div", BinaryOp::Div),
    ("unchecked_rem", BinaryOp::Rem),
    ("unchecked_shl", BinaryOp::ShlUnchecked),
    ("unchecked_shr", BinaryOp::ShrUnchecked),
    ("add_with_overflow", BinaryOp::AddWithOverflow),
    ("sub_with_overflow", BinaryOp::SubWithOverflow),
    ("mul_with_overflow", BinaryOp::MulWithOverflow),
    ("disjoint_bitor", BinaryOp::BitOr),
    ("three_way_compare", BinaryOp::Cmp),
    ("offset", BinaryOp::Offset),
    ("arith_offset", BinaryOp::Offset),
    ("fadd_fast", BinaryOp::Add),
    ("fsub_fast", BinaryOp::Sub),
    ("fmul_fast", BinaryOp::Mul),
    ("fdiv_fast", BinaryOp::Div),
    ("frem_fast", BinaryOp::Rem),
    ("fadd_algebraic", BinaryOp::Add),
    ("fsub_algebraic", BinaryOp::Sub),
    ("fmul_algebraic", BinaryOp::Mul),
    ("fdiv_algebraic", BinaryOp::Div),
    ("frem_algebraic", BinaryOp::Rem),
];

const GENERAL: &[(&str, Handler)] = &[
    ("black_box", |lowerer, call| lowerer.argument_value(call, 0)),
    ("likely", |lowerer, call| lowerer.argument_value(call, 0)),
    ("unlikely", |lowerer, call| lowerer.argument_value(call, 0)),
    ("assume", |_, _| Ok(Val::None)),
    ("cold_path", |_, _| Ok(Val::None)),
    ("forget", |_, _| Ok(Val::None)),
    ("abort", |_, _| Ok(Val::None)),
    ("unreachable", |_, _| Ok(Val::None)),
    ("size_of", |lowerer, call| lowerer.size_constant(call)),
    ("align_of", |lowerer, call| lowerer.align_constant(call)),
    ("discriminant_value", |lowerer, call| {
        lowerer.discriminant_value(call)
    }),
    ("prefetch_read_data", |_, _| Ok(Val::None)),
    ("prefetch_write_data", |_, _| Ok(Val::None)),
    ("prefetch_read_instruction", |_, _| Ok(Val::None)),
    ("prefetch_write_instruction", |_, _| Ok(Val::None)),
    ("is_val_statically_known", |lowerer, _| {
        Ok(Val::Scalar(lowerer.iconst(types::I8, 0)))
    }),
    ("select_unpredictable", |lowerer, call| {
        lowerer.select_value(call)
    }),
    ("size_of_val", |lowerer, call| lowerer.size_of_val(call)),
    ("align_of_val", |lowerer, call| lowerer.align_of_val(call)),
    ("vtable_size", |lowerer, call| lowerer.vtable_entry(call, 8)),
    ("vtable_align", |lowerer, call| {
        lowerer.vtable_entry(call, 16)
    }),
    ("transmute_unchecked", |lowerer, call| {
        let operand = call.args.first().ok_or_else(unsupported)?;
        lowerer.reinterpret(operand, call.dest)
    }),
    ("assert_inhabited", |_, _| Ok(Val::None)),
    ("assert_zero_valid", |_, _| Ok(Val::None)),
    ("integer_max", |lowerer, call| {
        lowerer.integer_extreme(call, Ordering::Maximum)
    }),
    ("integer_min", |lowerer, call| {
        lowerer.integer_extreme(call, Ordering::Minimum)
    }),
];

fn missing(name: &str) -> Capability {
    if name.starts_with("atomic_") {
        capability_for_generate_construct("atomic")
    } else {
        unsupported()
    }
}

/// The capability of an intrinsic operand read.
pub(super) fn operand_capability(name: &str) -> Capability {
    if name.starts_with("atomic_") {
        capability_for_generate_construct("atomic")
    } else {
        capability_for_generate_construct("arithmetic")
    }
}

fn find<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, value)| *value)
}

fn handler(name: &str) -> Option<Handler> {
    find(GENERAL, name)
        .or_else(|| find(super::bits::HANDLERS, name))
        .or_else(|| find(pointer::HANDLERS, name))
        .or_else(|| find(float::HANDLERS, name))
        .or_else(|| find(atomic::HANDLERS, name))
        .or_else(|| find(vector::HANDLERS, name))
        .or_else(|| find(super::vector::X86_HANDLERS, name))
}

/// Selects which operand an integer extreme returns.
#[derive(Clone, Copy)]
enum Ordering {
    Minimum,
    Maximum,
}

impl<'a> Lowerer<'a> {
    pub(super) fn intrinsic(
        &mut self,
        name: &str,
        type_args: &[LayoutId],
        term: &CallTerm<'_>,
    ) -> Lowered<()> {
        if name == "catch_unwind" {
            return self.catch_unwind(term);
        }
        let dest = self
            .code
            .place_layout(term.destination)
            .ok_or_else(unsupported)?;
        let call = Intrinsic {
            name,
            type_args,
            args: term.args,
            dest,
        };
        let value = match find(BINARY, name) {
            Some(op) => self.intrinsic_binary(op, &call)?,
            None => handler(name).ok_or_else(|| missing(name))?(self, &call)?,
        };
        self.finish_intrinsic(term, value)
    }

    /// Writes the result and continues, or traps a diverging intrinsic.
    pub(super) fn finish_intrinsic(&mut self, term: &CallTerm<'_>, value: Val) -> Lowered<()> {
        let Some(target) = term.target else {
            return self.trap();
        };
        let id = self
            .code
            .place_layout(term.destination)
            .ok_or_else(unsupported)?;
        if self.layout(id)?.size != 0 {
            self.write(term.destination, value)?;
        }
        self.goto(target)
    }

    fn intrinsic_binary(&mut self, op: BinaryOp, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [left, right] = call.args else {
            return Err(capability_for_generate_construct("arithmetic"));
        };
        self.binary(op, left, right)
    }

    pub(super) fn argument_value(&mut self, call: &Intrinsic<'_>, index: usize) -> Lowered<Val> {
        let operand = call.args.get(index).ok_or_else(unsupported)?;
        Ok(self.operand(operand)?.0)
    }

    /// The scalar value of one intrinsic operand.
    pub(super) fn scalar_argument(&mut self, call: &Intrinsic<'_>, index: usize) -> Lowered<Value> {
        self.argument_value(call, index)?
            .scalar(operand_capability(call.name))
    }

    fn type_layout(&self, call: &Intrinsic<'_>) -> Lowered<&'a Layout> {
        let [id] = call.type_args else {
            return Err(unsupported());
        };
        self.layout(*id)
    }

    fn size_constant(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let size = self.type_layout(call)?.size;
        Ok(Val::Scalar(self.iconst(types::I64, size)))
    }

    fn align_constant(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let align = self.type_layout(call)?.align;
        Ok(Val::Scalar(self.iconst(types::I64, align)))
    }

    fn discriminant_value(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [reference] = call.args else {
            return Err(capability_for_generate_construct("memory-access"));
        };
        let id = self.operand_layout(reference)?;
        let pointee = self.layout(id)?.pointee.ok_or_else(unsupported)?;
        let value = self.operand(reference)?.0;
        let cursor = deref_value(value, pointee)?;
        self.discriminant_at(cursor.addr, cursor.layout, call.dest)
    }

    fn select_value(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let condition = self.scalar_argument(call, 0)?;
        let first = self.argument_value(call, 1)?;
        let second = self.argument_value(call, 2)?;
        match (first, second) {
            (Val::None, Val::None) => Ok(Val::None),
            (Val::Scalar(a), Val::Scalar(b)) => {
                Ok(Val::Scalar(self.builder.ins().select(condition, a, b)))
            }
            (Val::Pair(a, b), Val::Pair(c, d)) => Ok(Val::Pair(
                self.builder.ins().select(condition, a, c),
                self.builder.ins().select(condition, b, d),
            )),
            (Val::Wide(first), Val::Wide(second)) => self.select_wide(condition, first, second),
            (Val::Memory(a), Val::Memory(b)) => {
                Ok(Val::Memory(self.builder.ins().select(condition, a, b)))
            }
            _ => Err(capability_for_generate_construct("arithmetic")),
        }
    }

    fn select_wide(
        &mut self,
        condition: Value,
        first: Wide<Value>,
        second: Wide<Value>,
    ) -> Lowered<Val> {
        let mut second = second.as_slice().iter();
        first
            .try_map(|_, register| {
                let other = *second.next().ok_or_else(unsupported)?;
                Ok(self.builder.ins().select(condition, register, other))
            })
            .map(Val::Wide)
    }

    fn integer_extreme(&mut self, call: &Intrinsic<'_>, ordering: Ordering) -> Lowered<Val> {
        let a = self.scalar_argument(call, 0)?;
        let b = self.scalar_argument(call, 1)?;
        let code = if self.is_signed(&call.args[0])? {
            IntCC::SignedLessThan
        } else {
            IntCC::UnsignedLessThan
        };
        let less = self.builder.ins().icmp(code, a, b);
        let (first, second) = match ordering {
            Ordering::Maximum => (b, a),
            Ordering::Minimum => (a, b),
        };
        Ok(Val::Scalar(self.builder.ins().select(less, first, second)))
    }

    fn vtable_entry(&mut self, call: &Intrinsic<'_>, offset: u64) -> Lowered<Val> {
        let vtable = self.scalar_argument(call, 0)?;
        let at = self.add_offset(vtable, offset);
        Ok(Val::Scalar(self.load_as(types::I64, at)))
    }
}
