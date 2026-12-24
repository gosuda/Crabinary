//! Enum and coroutine discriminants.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value};
use instance::layout::{LayoutId, Scalar, TagEncoding, Variant, Variants};
use instance::mir::Place;

use super::memory::Val;
use super::{Lowered, Lowerer, register_type, scalar_type, unsupported};

/// The niche encoding of an enum tag.
#[derive(Clone, Copy)]
struct Niche {
    untagged: u32,
    first: u32,
    last: u32,
    start: u128,
}

fn niche(encoding: TagEncoding) -> Option<Niche> {
    match encoding {
        TagEncoding::Direct => None,
        TagEncoding::Niche {
            untagged,
            first,
            last,
            niche_start,
        } => Some(Niche {
            untagged,
            first,
            last,
            start: niche_start,
        }),
    }
}

/// The variant at this index.
pub(super) fn variant_at(variants: &[Variant], index: u32) -> Lowered<&Variant> {
    usize::try_from(index)
        .ok()
        .and_then(|index| variants.get(index))
        .ok_or_else(unsupported)
}

impl Lowerer<'_> {
    pub(super) fn discriminant(&mut self, place: &Place, dest: LayoutId) -> Lowered<Val> {
        let cursor = self.memory(place)?;
        self.discriminant_at(cursor.addr, cursor.layout, dest)
    }

    pub(super) fn discriminant_at(
        &mut self,
        address: Value,
        id: LayoutId,
        dest: LayoutId,
    ) -> Lowered<Val> {
        let ty = register_type(self.layout(dest)?)?;
        let value = match &self.layout(id)?.variants {
            Variants::Empty => self.int_const(ty, 0)?,
            Variants::Single { discriminant, .. } => self.int_const(ty, *discriminant)?,
            Variants::Multiple {
                tag,
                tag_offset,
                encoding,
                variants: _,
            } => self.read_tag(address, (*tag, *tag_offset, *encoding), ty)?,
        };
        Ok(Val::Scalar(value))
    }

    fn read_tag(
        &mut self,
        address: Value,
        (tag, offset, encoding): (Scalar, u64, TagEncoding),
        ty: Type,
    ) -> Lowered<Value> {
        let at = self.add_offset(address, offset);
        let value = self.load_as(scalar_type(tag)?, at);
        self.decode(value, (tag, encoding), ty)
    }

    fn decode(
        &mut self,
        tag: Value,
        (scalar, encoding): (Scalar, TagEncoding),
        ty: Type,
    ) -> Lowered<Value> {
        let Some(niche) = niche(encoding) else {
            let signed = matches!(scalar, Scalar::Int { signed: true, .. });
            return self.resize_int(tag, ty, signed);
        };
        let tag_type = scalar_type(scalar)?;
        let start = self.int_const(tag_type, niche.start)?;
        let relative = self.builder.ins().isub(tag, start);
        let span = self.int_const(tag_type, u128::from(niche.last - niche.first))?;
        let hit = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, relative, span);
        let relative = self.resize_int(relative, ty, false)?;
        let first = self.int_const(ty, u128::from(niche.first))?;
        let index = self.builder.ins().iadd(relative, first);
        let untagged = self.int_const(ty, u128::from(niche.untagged))?;
        Ok(self.builder.ins().select(hit, index, untagged))
    }

    /// Writes the tag that makes `variant` the active variant.
    pub(super) fn set_tag(&mut self, address: Value, id: LayoutId, variant: u32) -> Lowered<()> {
        let Variants::Multiple {
            tag,
            tag_offset,
            encoding,
            variants,
        } = &self.layout(id)?.variants
        else {
            return Ok(());
        };
        let bits = match niche(*encoding) {
            None => variant_at(variants, variant)?.discriminant,
            Some(niche) if niche.untagged == variant => return Ok(()),
            Some(niche) => niche
                .start
                .wrapping_add(u128::from(variant.wrapping_sub(niche.first))),
        };
        let ty = scalar_type(*tag)?;
        let width = u128::MAX >> (128 - ty.bits());
        let value = self.int_const(ty, bits & width)?;
        let at = self.add_offset(address, *tag_offset);
        self.store_at(at, value);
        Ok(())
    }
}
