//! Virtual dispatch: the receiver's wide pointer, the vtable slot and the thin
//! receiver ABI.

use rustc_abi::FieldIdx;
use rustc_middle::mir::{Body as MirBody, Operand as MirOperand, Place as MirPlace};
use rustc_middle::ty::layout::{LayoutCx, TyAndLayout};
use rustc_middle::ty::{self, Ty, TypingEnv};

use instance::abi::AbiId;
use instance::mir::{
    CastKind, Operand, Place, Projection as B5Projection, ProjectionKind, Rvalue, UnaryOp,
};

use super::super::Projection;
use super::super::error::ProjectError;
use super::call::Prefix;

impl<'tcx> Projection<'tcx> {
    /// The wide `*dyn Trait` pointer inside a virtual receiver.
    pub(super) fn receiver_pointer(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        receiver: &MirOperand<'tcx>,
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<Place, ProjectError> {
        let (MirOperand::Copy(place) | MirOperand::Move(place)) = receiver else {
            return Err(ProjectError::Unsupported("constant virtual receiver"));
        };
        let mut place: MirPlace<'tcx> = *place;
        let mut ty = place.ty(&body.local_decls, self.tcx).ty;
        if matches!(ty.kind(), ty::Dynamic(..)) {
            let wide = Ty::new_mut_ptr(self.tcx, ty);
            let layout = self.layout_id(&mut tables.layouts, wide)?;
            let value = Rvalue::AddressOf(self.place(tables, body, &place)?);
            return prefix.temp(layout, value);
        }
        let cx = LayoutCx::new(self.tcx, TypingEnv::fully_monomorphized());
        while !is_pointer(ty) {
            let layout: TyAndLayout<'tcx> = self
                .tcx
                .layout_of(TypingEnv::fully_monomorphized().as_query_input(ty))
                .map_err(|error| ProjectError::Reference(format!("receiver: {error:?}")))?;
            let (index, field) = layout
                .non_1zst_field(&cx)
                .ok_or(ProjectError::Unsupported("virtual receiver"))?;
            ty = field.ty;
            place = self
                .tcx
                .mk_place_field(place, FieldIdx::from_usize(index.as_usize()), ty);
        }
        self.place(tables, body, &place)
    }

    /// The ABI of a virtual callee, with its receiver passed as a thin pointer.
    pub(super) fn virtual_abi(
        &mut self,
        tables: &mut super::super::Tables,
        instance: ty::Instance<'tcx>,
    ) -> Result<AbiId, ProjectError> {
        let id = self.fn_abi(tables, instance)?;
        let mut record = usize::try_from(id.0)
            .ok()
            .and_then(|index| tables.abis.get(index))
            .cloned()
            .ok_or(ProjectError::Unsupported("virtual ABI record"))?;
        let thin = self.layout_id(&mut tables.layouts, self.thin_pointer())?;
        let receiver = record
            .args
            .first_mut()
            .ok_or(ProjectError::Unsupported("virtual ABI receiver"))?;
        receiver.layout = thin;
        let index = tables
            .abis
            .iter()
            .position(|existing| *existing == record)
            .unwrap_or_else(|| {
                tables.abis.push(record);
                tables.abis.len() - 1
            });
        u32::try_from(index)
            .map(AbiId)
            .map_err(|_| ProjectError::Unsupported("too many ABI records"))
    }

    fn thin_pointer(&self) -> Ty<'tcx> {
        Ty::new_mut_ptr(self.tcx, self.tcx.types.unit)
    }

    /// The data pointer of `receiver` and the function pointer in vtable `slot`.
    pub(super) fn vtable_slot(
        &mut self,
        tables: &mut super::super::Tables,
        receiver: Place,
        slot: usize,
        prefix: &mut Prefix<'_, '_>,
    ) -> Result<(Place, Place), ProjectError> {
        let thin = self.layout_id(&mut tables.layouts, self.thin_pointer())?;
        let data = prefix.temp(
            thin,
            Rvalue::Cast {
                kind: CastKind::PtrToPtr,
                operand: Operand::Copy(receiver.clone()),
                layout: thin,
            },
        )?;
        let count = u64::try_from(slot + 1)
            .map_err(|_| ProjectError::Unsupported("vtable slot above u64"))?;
        let entries = Ty::new_array(self.tcx, self.thin_pointer(), count);
        let table = Ty::new_imm_ptr(self.tcx, entries);
        let table = self.layout_id(&mut tables.layouts, table)?;
        let metadata = Rvalue::Unary {
            op: UnaryOp::PtrMetadata,
            operand: Operand::Copy(receiver),
        };
        let mut entry = prefix.temp(table, metadata)?;
        entry.projection.push(B5Projection {
            kind: ProjectionKind::Deref,
            layout: self.layout_id(&mut tables.layouts, entries)?,
        });
        entry.projection.push(B5Projection {
            kind: ProjectionKind::ConstantIndex {
                offset: count - 1,
                from_end: false,
            },
            layout: thin,
        });
        let pointer = prefix.temp(thin, Rvalue::Use(Operand::Copy(entry)))?;
        Ok((data, pointer))
    }
}

/// A raw pointer or reference, possibly behind a non-null pattern type.
fn is_pointer(ty: Ty<'_>) -> bool {
    match ty.kind() {
        ty::RawPtr(..) | ty::Ref(..) => true,
        ty::Pat(base, _) => is_pointer(*base),
        _ => false,
    }
}
