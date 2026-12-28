//! The types of places, operands and rvalues.

use super::tables::{all_layouts, layout};
use super::{Unresolved, VerifyError};
use crate::body::{Body, Code, SymbolId};
use crate::layout::{Fields, Layout, LayoutId, Repr, Scalar, Variants};
use crate::mir::{BinaryOp, Operand, Place, Projection, ProjectionKind, Rvalue, UnaryOp};

#[derive(Clone, Copy)]
pub(super) struct Types<'a> {
    pub(super) body: &'a Body,
    pub(super) code: &'a Code,
}

impl<'a> Types<'a> {
    fn layout(&self, id: LayoutId) -> Result<&'a Layout, VerifyError> {
        layout(&self.body.layouts, id)
    }

    /// The destination type must be the found type.
    pub(super) fn expect(&self, destination: LayoutId, found: LayoutId) -> Result<(), VerifyError> {
        require(
            self.body.layouts.compatible(destination, found),
            destination,
        )
    }

    pub(super) fn symbol(&self, id: SymbolId) -> Result<(), VerifyError> {
        self.body
            .symbol_ref(id)
            .map(drop)
            .ok_or(VerifyError::Symbol(id))
    }

    pub(super) fn operand(&self, operand: &Operand) -> Result<LayoutId, VerifyError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.place(place),
            Operand::Constant(id) => self
                .body
                .constant(*id)
                .map(|constant| constant.layout)
                .ok_or(VerifyError::UnresolvedConstant(Unresolved::Constant(*id))),
        }
    }

    pub(super) fn place(&self, place: &Place) -> Result<LayoutId, VerifyError> {
        let base = self
            .code
            .local(place.local)
            .ok_or(VerifyError::Local(place.local))?;
        place
            .projection
            .iter()
            .try_fold(base, |base, step| self.project(base, *step))
    }

    fn project(&self, base: LayoutId, step: Projection) -> Result<LayoutId, VerifyError> {
        let base_layout = self.layout(base)?;
        self.layout(step.layout)?;
        self.index_local(step.kind)?;
        if self.step_fits((base, base_layout), step) {
            Ok(step.layout)
        } else {
            Err(VerifyError::Projection(base))
        }
    }

    /// Whether the layout of one projection step follows from its base.
    fn step_fits(&self, (base, base_layout): (LayoutId, &Layout), step: Projection) -> bool {
        match step.kind {
            ProjectionKind::Deref => self.is(base_layout.pointee, step.layout),
            ProjectionKind::Field(index) => self.is(field(&base_layout.fields, index), step.layout),
            ProjectionKind::Downcast(variant) => {
                dead_variant(base_layout, variant)
                    || self.is(variant_layout(base, base_layout, variant), step.layout)
            }
            ProjectionKind::Index(_) | ProjectionKind::ConstantIndex { .. } => {
                self.is(element(&base_layout.fields), step.layout)
            }
            ProjectionKind::Subslice { .. } => element(&base_layout.fields).is_some(),
        }
    }

    /// The local that an index projection reads must exist.
    fn index_local(&self, kind: ProjectionKind) -> Result<(), VerifyError> {
        match kind {
            ProjectionKind::Index(local) => self
                .code
                .local(local)
                .map(drop)
                .ok_or(VerifyError::Local(local)),
            _ => Ok(()),
        }
    }

    fn is(&self, expected: Option<LayoutId>, found: LayoutId) -> bool {
        expected.is_some_and(|expected| self.body.layouts.compatible(expected, found))
    }

    pub(super) fn rvalue(&self, dest: LayoutId, value: &Rvalue) -> Result<(), VerifyError> {
        match value {
            Rvalue::Use(operand) => self.expect_operand(dest, operand),
            Rvalue::Repeat { value, count } => self.repeat(dest, value, *count),
            Rvalue::AddressOf(place) => self.address_of(dest, place),
            Rvalue::ThreadLocalAddress(symbol) => self
                .symbol(*symbol)
                .and_then(|()| self.layout(dest))
                .and_then(|layout| require(layout.pointee.is_some(), dest)),
            Rvalue::Discriminant(place) => self.discriminant(dest, place),
            Rvalue::WidePointer { data, metadata } => self.wide_pointer(dest, data, metadata),
            Rvalue::Aggregate {
                variant,
                union_field,
                fields,
            } => self.aggregate(dest, *variant, *union_field, fields),
            _ => self.checked_rvalue(dest, value),
        }
    }

    fn checked_rvalue(&self, dest: LayoutId, value: &Rvalue) -> Result<(), VerifyError> {
        match value {
            Rvalue::Cast {
                operand, layout, ..
            } => self.cast(dest, operand, *layout),
            Rvalue::Binary { op, left, right } => self.binary(dest, *op, left, right),
            Rvalue::Unary { op, operand } => self.unary(dest, *op, operand),
            _ => Err(VerifyError::Projection(dest)),
        }
    }

    fn expect_operand(&self, dest: LayoutId, operand: &Operand) -> Result<(), VerifyError> {
        let found = self.operand(operand)?;
        self.expect(dest, found)
    }

    fn repeat(&self, dest: LayoutId, value: &Operand, count: u64) -> Result<(), VerifyError> {
        let found = self.operand(value)?;
        match self.layout(dest)?.fields {
            Fields::Array {
                element,
                count: length,
                ..
            } if length == count => self.expect(element, found),
            _ => Err(VerifyError::TypeMismatch { destination: dest }),
        }
    }

    fn address_of(&self, dest: LayoutId, place: &Place) -> Result<(), VerifyError> {
        let target = self.place(place)?;
        require(self.is(self.layout(dest)?.pointee, target), dest)
    }

    fn cast(&self, dest: LayoutId, operand: &Operand, layout: LayoutId) -> Result<(), VerifyError> {
        self.operand(operand)?;
        all_layouts(&self.body.layouts, [layout])?;
        self.expect(dest, layout)
    }

    fn binary(
        &self,
        dest: LayoutId,
        op: BinaryOp,
        left: &Operand,
        right: &Operand,
    ) -> Result<(), VerifyError> {
        let left = self.operand(left)?;
        let right = self.operand(right)?;
        match Shape::of(op) {
            Shape::Same => self
                .expect(left, right)
                .and_then(|()| self.expect(dest, left)),
            Shape::Shift => self.expect(dest, left),
            Shape::Compare => self
                .expect(left, right)
                .and_then(|()| self.scalar_bits(dest, 8)),
            Shape::Overflow => self
                .expect(left, right)
                .and_then(|()| self.overflow_pair(dest, left)),
        }
    }

    fn scalar_bits(&self, dest: LayoutId, width: u16) -> Result<(), VerifyError> {
        let fits = match self.layout(dest)?.repr {
            Repr::Scalar(Scalar::Int { bits, .. }) => bits == width,
            Repr::Scalar(Scalar::Bool) => width == 8,
            _ => false,
        };
        require(fits, dest)
    }

    fn overflow_pair(&self, dest: LayoutId, left: LayoutId) -> Result<(), VerifyError> {
        let fields = &self.layout(dest)?.fields;
        let flag = field(fields, 1).ok_or(VerifyError::TypeMismatch { destination: dest })?;
        require(self.is(field(fields, 0), left), dest)?;
        self.scalar_bits(flag, 8)
    }

    fn unary(&self, dest: LayoutId, op: UnaryOp, operand: &Operand) -> Result<(), VerifyError> {
        let found = self.operand(operand)?;
        match op {
            UnaryOp::Not | UnaryOp::Neg => self.expect(dest, found),
            UnaryOp::PtrMetadata => Ok(()),
        }
    }

    fn discriminant(&self, dest: LayoutId, place: &Place) -> Result<(), VerifyError> {
        self.place(place)?;
        let fits = matches!(self.layout(dest)?.repr, Repr::Scalar(Scalar::Int { .. }));
        require(fits, dest)
    }

    /// A wide pointer takes a data pointer and metadata. Every other type takes
    /// one operand per field of the variant.
    fn aggregate(
        &self,
        dest: LayoutId,
        variant: u32,
        union_field: Option<u32>,
        operands: &[Operand],
    ) -> Result<(), VerifyError> {
        let target = self.layout(dest)?;
        if dead_variant(target, variant) {
            return Ok(());
        }
        let Some(id) = variant_layout(dest, target, variant) else {
            return Err(VerifyError::Variant(dest));
        };
        let layout = self.layout(id)?;
        self.variant_operands(dest, (&layout.fields, union_field), operands)
    }

    /// One operand per field of the variant layout.
    fn variant_operands(
        &self,
        dest: LayoutId,
        (fields, union_field): (&Fields, Option<u32>),
        operands: &[Operand],
    ) -> Result<(), VerifyError> {
        match (fields, union_field) {
            (Fields::Union(_), Some(index)) => {
                self.members(dest, &[field(fields, index)], operands)
            }
            (Fields::Offsets(list), None) => {
                let list: Vec<_> = list.iter().map(|field| Some(field.layout)).collect();
                self.members(dest, &list, operands)
            }
            (Fields::Array { element, count, .. }, None) => {
                self.elements(dest, *element, *count, operands)
            }
            (Fields::Primitive, None) if operands.is_empty() => Ok(()),
            _ => Err(VerifyError::Variant(dest)),
        }
    }

    fn wide_pointer(
        &self,
        dest: LayoutId,
        data: &Operand,
        metadata: &Operand,
    ) -> Result<(), VerifyError> {
        require(self.layout(dest)?.pointee.is_some(), dest)?;
        self.operand(metadata)?;
        let data = self.operand(data)?;
        require(self.layout(data)?.pointee.is_some(), dest)?;
        Ok(())
    }

    fn members(
        &self,
        dest: LayoutId,
        expected: &[Option<LayoutId>],
        operands: &[Operand],
    ) -> Result<(), VerifyError> {
        if expected.len() != operands.len() {
            return Err(VerifyError::Variant(dest));
        }
        expected
            .iter()
            .zip(operands)
            .try_for_each(|(expected, operand)| {
                let found = self.operand(operand)?;
                require(self.is(*expected, found), dest)
            })
    }

    fn elements(
        &self,
        dest: LayoutId,
        element: LayoutId,
        count: u64,
        operands: &[Operand],
    ) -> Result<(), VerifyError> {
        if u64::try_from(operands.len()).ok() != Some(count) {
            return Err(VerifyError::Variant(dest));
        }
        operands
            .iter()
            .try_for_each(|operand| self.expect_operand(element, operand))
    }
}

/// How a binary operator relates its operand and result types.
enum Shape {
    Same,
    Shift,
    Compare,
    Overflow,
}

impl Shape {
    fn of(op: BinaryOp) -> Shape {
        if matches!(
            op,
            BinaryOp::Shl
                | BinaryOp::ShlUnchecked
                | BinaryOp::Shr
                | BinaryOp::ShrUnchecked
                | BinaryOp::Offset
        ) {
            return Shape::Shift;
        }
        if matches!(
            op,
            BinaryOp::Eq
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Ne
                | BinaryOp::Ge
                | BinaryOp::Gt
                | BinaryOp::Cmp
        ) {
            return Shape::Compare;
        }
        let overflow = matches!(
            op,
            BinaryOp::AddWithOverflow | BinaryOp::SubWithOverflow | BinaryOp::MulWithOverflow
        );
        if overflow {
            Shape::Overflow
        } else {
            Shape::Same
        }
    }
}

fn require(holds: bool, destination: LayoutId) -> Result<(), VerifyError> {
    if holds {
        Ok(())
    } else {
        Err(VerifyError::TypeMismatch { destination })
    }
}

fn element(fields: &Fields) -> Option<LayoutId> {
    match fields {
        Fields::Array { element, .. } => Some(*element),
        Fields::Primitive | Fields::Union(_) | Fields::Offsets(_) => None,
    }
}

fn field(fields: &Fields, index: u32) -> Option<LayoutId> {
    let index = usize::try_from(index).ok()?;
    match fields {
        Fields::Union(members) => members.get(index).copied(),
        Fields::Offsets(members) => members.get(index).map(|field| field.layout),
        Fields::Primitive | Fields::Array { .. } => None,
    }
}

/// Whether the layout proves the variant uninhabited: another variant is the only one. Code that downcasts to it is unreachable.
fn dead_variant(layout: &Layout, variant: u32) -> bool {
    matches!(layout.variants, Variants::Empty)
        || matches!(layout.variants, Variants::Single { index, .. } if index != variant)
}

/// The layout of one variant: itself for a single-variant type.
fn variant_layout(id: LayoutId, layout: &Layout, variant: u32) -> Option<LayoutId> {
    match &layout.variants {
        Variants::Empty => None,
        Variants::Single { index, .. } => (*index == variant).then_some(id),
        Variants::Multiple { variants, .. } => variants
            .get(usize::try_from(variant).ok()?)
            .map(|variant| variant.layout),
    }
}
