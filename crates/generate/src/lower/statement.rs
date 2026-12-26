//! Statements and rvalues.

use cranelift_codegen::ir::types;
use instance::layout::{LayoutId, Repr};
use instance::mir::{Place, Rvalue, Statement, StatementKind};

use super::memory::Val;
use super::{Lowered, Lowerer, construct, unsupported};

impl Lowerer<'_> {
    pub(super) fn statements(&mut self, statements: &[Statement]) -> Lowered<()> {
        for statement in statements {
            self.set_source(statement.loc)?;
            self.statement(&statement.kind)?;
        }
        Ok(())
    }

    fn statement(&mut self, kind: &StatementKind) -> Lowered<()> {
        match kind {
            StatementKind::Assign { place, value } => self.assign(place, value),
            StatementKind::Assume(_) => Ok(()),
            StatementKind::SetDiscriminant { place, variant } => {
                let cursor = self.memory(place)?;
                self.set_tag(cursor.addr, cursor.layout, *variant)
            }
            StatementKind::CopyNonOverlapping {
                source,
                destination,
                count,
            } => self.copy_elements([destination, source, count], "memcpy"),
        }
    }

    fn assign(&mut self, place: &Place, value: &Rvalue) -> Lowered<()> {
        let id = self.code.place_layout(place).ok_or_else(unsupported)?;
        if self.layout(id)?.size == 0 {
            return Ok(());
        }
        let value = self.rvalue(value, id)?;
        self.write(place, value)
    }

    fn rvalue(&mut self, value: &Rvalue, dest: LayoutId) -> Lowered<Val> {
        match value {
            Rvalue::Use(operand) => self.operand(operand).map(|(value, _)| value),
            Rvalue::AddressOf(place) => self.address_of(place, dest),
            Rvalue::ThreadLocalAddress(symbol) => {
                self.thread_local_address(*symbol).map(Val::Scalar)
            }
            Rvalue::Discriminant(place) => self.discriminant(place, dest),
            Rvalue::WidePointer { data, metadata } => self.wide_pointer(dest, data, metadata),
            Rvalue::Aggregate {
                variant,
                fields,
                union_field: _,
            } => self.aggregate(dest, *variant, fields),
            Rvalue::Repeat { value, count } => self.repeat(dest, value, *count),
            _ => self.arithmetic_rvalue(dest, value),
        }
    }

    fn arithmetic_rvalue(&mut self, _dest: LayoutId, value: &Rvalue) -> Lowered<Val> {
        match value {
            Rvalue::Cast {
                kind,
                operand,
                layout,
            } => self.cast(*kind, operand, *layout),
            Rvalue::Binary { op, left, right } => self.binary(*op, left, right),
            Rvalue::Unary { op, operand } => self.unary(*op, operand),
            _ => Err(construct("arithmetic")),
        }
    }

    fn address_of(&mut self, place: &Place, dest: LayoutId) -> Lowered<Val> {
        let cursor = self.memory(place)?;
        if !matches!(self.layout(dest)?.repr, Repr::ScalarPair(..)) {
            return Ok(Val::Scalar(cursor.addr));
        }
        let meta = cursor.meta.ok_or_else(unsupported)?;
        debug_assert_eq!(self.builder.func.dfg.value_type(cursor.addr), types::I64);
        Ok(Val::Pair(cursor.addr, meta))
    }
}
