//! Local storage selection, parameters and whole-local access.

use cranelift_codegen::ir::{Block, Type, Value};
use cranelift_frontend::Variable;
use instance::body::Code;
use instance::layout::{Layout, LayoutId, Repr};
use instance::mir::{LocalId, Operand, Place, ProjectionKind, Rvalue, StatementKind};
use instance::terminator::{Callee, TerminatorKind};

mod exact;
use super::memory::{Val, Wide, wide_types};
use super::{Local, Lowered, Lowerer, construct, ensure, pair_types, register_type, unsupported};
use crate::abi::{CastPlan, Passing};

/// How a statement reaches a place.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Whole,
    Address,
    Tag,
}

/// A place forces memory when it is projected other than through a leading
/// deref, when its address is taken or when its tag is accessed.
fn forces_memory(place: &Place, access: Access) -> bool {
    let deref = place
        .projection
        .iter()
        .any(|step| step.kind == ProjectionKind::Deref);
    let leading = place
        .projection
        .first()
        .is_some_and(|step| step.kind == ProjectionKind::Deref);
    let projected = !place.projection.is_empty() && !leading;
    let direct = match access {
        Access::Whole => false,
        Access::Address => !deref,
        Access::Tag => place.projection.is_empty(),
    };
    projected || direct
}

struct Marks(Vec<bool>);

impl Marks {
    fn place(&mut self, place: &Place, access: Access) {
        if !forces_memory(place, access) {
            return;
        }
        let index = usize::try_from(place.local.0).unwrap_or(usize::MAX);
        if let Some(mark) = self.0.get_mut(index) {
            *mark = true;
        }
    }

    fn operand(&mut self, operand: &Operand) {
        if let Operand::Copy(place) | Operand::Move(place) = operand {
            self.place(place, Access::Whole);
        }
    }

    fn operands<'o>(&mut self, operands: impl IntoIterator<Item = &'o Operand>) {
        for operand in operands {
            self.operand(operand);
        }
    }

    fn statement(&mut self, kind: &StatementKind) {
        match kind {
            StatementKind::Assign { place, value } => {
                self.place(place, Access::Whole);
                self.rvalue(value);
            }
            StatementKind::SetDiscriminant { place, .. } => self.place(place, Access::Tag),
            StatementKind::Assume(operand) => self.operand(operand),
            StatementKind::CopyNonOverlapping {
                source,
                destination,
                count,
            } => self.operands([source, destination, count]),
        }
    }

    fn rvalue(&mut self, value: &Rvalue) {
        match value {
            Rvalue::AddressOf(place) => self.place(place, Access::Address),
            Rvalue::Discriminant(place) => self.place(place, Access::Tag),
            Rvalue::Use(operand)
            | Rvalue::Repeat { value: operand, .. }
            | Rvalue::Cast { operand, .. }
            | Rvalue::Unary { operand, .. } => self.operand(operand),
            Rvalue::Binary { left, right, .. } => self.operands([left, right]),
            Rvalue::Aggregate { fields, .. } => self.operands(fields),
            Rvalue::WidePointer { data, metadata } => self.operands([data, metadata]),
            Rvalue::ThreadLocalAddress(_) => {}
        }
    }

    fn callee(&mut self, callee: &Callee) {
        if let Callee::Indirect { pointer, .. } = callee {
            self.operand(pointer);
        }
    }

    fn terminator(&mut self, kind: &TerminatorKind) {
        match kind {
            TerminatorKind::Switch { value, .. } => self.operand(value),
            TerminatorKind::Call {
                callee,
                args,
                destination,
                ..
            } => {
                self.callee(callee);
                self.operands(args);
                self.place(destination, Access::Whole);
            }
            _ => {}
        }
    }
}

fn memory_locals(code: &Code) -> Vec<bool> {
    let mut marks = Marks(vec![false; code.locals.len()]);
    for block in &code.blocks {
        for statement in &block.statements {
            marks.statement(&statement.kind);
        }
        marks.terminator(&block.terminator.kind);
    }
    marks.0
}

/// The next block parameter.
fn next(params: &mut impl Iterator<Item = Value>) -> Lowered<Value> {
    params.next().ok_or_else(unsupported)
}

impl Lowerer<'_> {
    pub(super) fn declare_locals(&mut self) -> Lowered<()> {
        let marks = memory_locals(self.code);
        for (id, memory) in self.code.locals.iter().zip(marks) {
            let local = self.declare_local(*id, memory)?;
            self.locals.push(local);
        }
        Ok(())
    }

    fn declare_local(&mut self, id: LayoutId, memory: bool) -> Lowered<Local> {
        let layout = self.layout(id)?;
        if layout.size == 0 {
            return Ok(Local::Memory(
                self.iconst(cranelift_codegen::ir::types::I64, layout.align.max(1)),
            ));
        }
        if let Some(types) = wide_types(layout).filter(|_| !memory) {
            return self.declare_wide(types);
        }
        match layout.repr {
            Repr::ScalarPair(..) if !memory => self.declare_pair(layout),
            Repr::Scalar(_) | Repr::Vector { .. } if !memory => {
                let ty = register_type(layout)?;
                Ok(Local::Scalar(self.builder.declare_var(ty)))
            }
            _ => Ok(Local::Memory(self.slot(layout.size, layout.align)?)),
        }
    }

    fn declare_pair(&mut self, layout: &Layout) -> Lowered<Local> {
        let parts = pair_types(layout)?;
        Ok(Local::Pair(
            self.builder.declare_var(parts.first),
            self.builder.declare_var(parts.second),
        ))
    }

    fn declare_wide(&mut self, types: Wide<Type>) -> Lowered<Local> {
        types
            .try_map(|_, ty| Ok(self.builder.declare_var(ty)))
            .map(Local::Wide)
    }

    pub(super) fn define_params(&mut self, entry: Block) -> Lowered<()> {
        let signature = self.signature;
        let mut params = self.builder.block_params(entry).to_vec().into_iter();
        if signature.ret == Passing::Indirect {
            self.set_local(0, Local::Memory(next(&mut params)?))?;
        }
        for (index, passing) in signature.args.iter().enumerate() {
            self.define_param(index + 1, passing, &mut params)?;
        }
        Ok(())
    }

    fn define_param(
        &mut self,
        index: usize,
        passing: &Passing,
        params: &mut impl Iterator<Item = Value>,
    ) -> Lowered<()> {
        match passing {
            Passing::Ignore => Ok(()),
            Passing::Promoted { .. } => Err(construct("call")),
            Passing::Direct => self.assign_local(index, Val::Scalar(next(params)?)),
            Passing::Pair => self.define_pair(index, params),
            Passing::Cast(plan) => self.define_cast(index, plan, params),
            Passing::Indirect => self.set_local(index, Local::Memory(next(params)?)),
        }
    }

    fn define_pair(
        &mut self,
        index: usize,
        params: &mut impl Iterator<Item = Value>,
    ) -> Lowered<()> {
        let pair = Val::Pair(next(params)?, next(params)?);
        self.assign_local(index, pair)
    }

    fn define_cast(
        &mut self,
        index: usize,
        plan: &CastPlan,
        params: &mut impl Iterator<Item = Value>,
    ) -> Lowered<()> {
        let regs: Vec<Value> = params.by_ref().take(plan.regs.len()).collect();
        let id = self.local_layout(index)?;
        let value = self.spread(plan, &regs, id)?;
        self.assign_local(index, value)
    }

    fn set_local(&mut self, index: usize, local: Local) -> Lowered<()> {
        *self.locals.get_mut(index).ok_or_else(unsupported)? = local;
        Ok(())
    }

    pub(super) fn local_layout(&self, index: usize) -> Lowered<LayoutId> {
        let index = u32::try_from(index).map_err(|_| construct("memory-access"))?;
        self.code.local(LocalId(index)).ok_or_else(unsupported)
    }

    pub(super) fn read_local(&mut self, index: usize) -> Lowered<Val> {
        match *self.locals.get(index).ok_or_else(unsupported)? {
            Local::Scalar(var) => Ok(Val::Scalar(self.use_var(var)?)),
            Local::Pair(first, second) => {
                Ok(Val::Pair(self.use_var(first)?, self.use_var(second)?))
            }
            Local::Wide(vars) => vars.try_map(|_, var| self.use_var(var)).map(Val::Wide),
            Local::Memory(address) => self.read_memory_local(index, address),
        }
    }

    fn read_memory_local(&mut self, index: usize, address: Value) -> Lowered<Val> {
        let id = self.local_layout(index)?;
        let layout = self.layout(id)?;
        match layout.repr {
            Repr::ScalarPair(..) => self.read_pair_local(address, layout),
            _ => self.load(address, id),
        }
    }

    fn read_pair_local(&mut self, address: Value, layout: &Layout) -> Lowered<Val> {
        let parts = pair_types(layout)?;
        ensure(layout.size >= parts.offset + u64::from(parts.second.bytes()))?;
        let first = self.load_as(parts.first, address);
        let second_at = self.add_offset(address, parts.offset);
        let second = self.load_as(parts.second, second_at);
        Ok(Val::Pair(first, second))
    }

    fn use_var(&mut self, var: Variable) -> Lowered<Value> {
        self.builder
            .try_use_var(var)
            .map_err(|_| construct("memory-access"))
    }

    fn def_var(&mut self, var: Variable, value: Value) -> Lowered<()> {
        self.builder
            .try_def_var(var, value)
            .map_err(|_| construct("memory-access"))
    }

    fn def_pair(&mut self, first: Variable, second: Variable, value: Val) -> Lowered<()> {
        let (left, right) = value.pair(construct("memory-access"))?;
        self.def_var(first, left)?;
        self.def_var(second, right)
    }

    fn def_wide(&mut self, vars: Wide<Variable>, value: Wide<Value>) -> Lowered<()> {
        ensure(vars.as_slice().len() == value.as_slice().len())?;
        for (var, register) in vars.as_slice().iter().zip(value.as_slice()) {
            self.def_var(*var, *register)?;
        }
        Ok(())
    }

    pub(super) fn assign_local(&mut self, index: usize, value: Val) -> Lowered<()> {
        match *self.locals.get(index).ok_or_else(unsupported)? {
            Local::Scalar(var) => self.def_var(var, value.scalar(construct("memory-access"))?),
            Local::Pair(first, second) => self.def_pair(first, second, value),
            Local::Wide(vars) => self.def_wide(vars, value.wide(construct("memory-access"))?),
            Local::Memory(address) => {
                let id = self.local_layout(index)?;
                self.store(address, id, value)
            }
        }
    }

    /// A slot large enough for the value and for every cast register.
    fn cast_slot(&mut self, plan: &CastPlan, id: LayoutId) -> Lowered<Value> {
        let layout = self.layout(id)?;
        self.slot(layout.size.max(plan.size), layout.align.max(8))
    }

    /// Writes cast registers into memory and reads the value back.
    pub(super) fn spread(&mut self, plan: &CastPlan, regs: &[Value], id: LayoutId) -> Lowered<Val> {
        let address = self.cast_slot(plan, id)?;
        for ((offset, bytes, _), value) in plan.regs.iter().zip(regs) {
            let at = self.add_offset(address, *offset);
            self.store_exact(at, *value, *bytes);
        }
        self.load(address, id)
    }

    /// The cast registers of a value.
    pub(super) fn gather(
        &mut self,
        plan: &CastPlan,
        value: Val,
        id: LayoutId,
    ) -> Lowered<Vec<Value>> {
        let address = self.cast_slot(plan, id)?;
        self.store(address, id, value)?;
        Ok(plan
            .regs
            .iter()
            .map(|(offset, bytes, ty)| {
                let at = self.add_offset(address, *offset);
                self.load_exact(*ty, *bytes, at)
            })
            .collect())
    }
}
