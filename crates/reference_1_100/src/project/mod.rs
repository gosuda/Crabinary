//! B5 projection of monomorphic functions, shims and statics (S1 task 10, D4).
//!
//! Converts monomorphic items of the pinned compiler into [`RawInstance`]
//! values without leaking any `rustc_*` type across the boundary.

mod abi;
mod allocator;
mod call;
mod coercion;
mod constant;
mod drop_assert;
mod function;
mod layout;
mod mir;
mod rvalue;
mod shim;
mod tables;
mod terminator;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;

use instance::body::{Linkage, TargetDescriptor, Visibility};
use instance::record::RawInstance;
use receipt::capability::{Capability, capability_for_generate_construct};
use receipt::keys::Pin;
use rustc_attr_ir::Linkage as HirLinkage;
use rustc_hir::def_id::DefId;
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::mono::{MonoItem, MonoItemData, Visibility as MonoVisibility};
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_span::Symbol as SpanSymbol;
use rustc_target::spec::RelocModel;

pub use self::allocator::synthesize_allocator_shims;
pub use self::shim::synthesize_entry_shim;
use self::tables::ItemMeta;

/// Why one monomorphic item could not be projected to a B5 [`RawInstance`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionError {
    capability: Capability,
    detail: String,
}

impl ProjectionError {
    /// Builds an error attributed to a named `generate.*` construct.
    #[must_use]
    pub fn construct(construct: &str, detail: impl Into<String>) -> ProjectionError {
        ProjectionError {
            capability: capability_for_generate_construct(construct),
            detail: detail.into(),
        }
    }

    /// Builds an error attributed to `generate.unknown`.
    #[must_use]
    pub fn unknown(detail: impl Into<String>) -> ProjectionError {
        Self::construct("unknown", detail)
    }

    /// The `generate.*` capability that owns the unsupported construct.
    #[must_use]
    pub fn capability(&self) -> &Capability {
        &self.capability
    }

    /// Human-readable description of the construct that blocked projection.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {}",
            String::from(self.capability.clone()),
            self.detail
        )
    }
}

impl std::error::Error for ProjectionError {}

/// Extracts the B5 [`TargetDescriptor`] from the active compiler session.
#[must_use]
pub fn target_descriptor(sess: &Session) -> TargetDescriptor {
    let triple = rustc_codegen_ssa::back::versioned_llvm_target(sess).into_owned();
    let cpu = sess
        .opts
        .cg
        .target_cpu
        .clone()
        .unwrap_or_else(|| sess.target.cpu.to_string());
    let features: BTreeSet<String> = sess
        .internal_target_features
        .iter()
        .map(|feature| feature.as_str().to_owned())
        .collect();
    let pic = !matches!(
        sess.relocation_model(),
        RelocModel::Static | RelocModel::DynamicNoPic
    );
    TargetDescriptor {
        triple,
        cpu,
        features: features.into_iter().collect(),
        pic,
    }
}

/// Collects and projects every monomorphic item of the current crate unit.
///
/// # Errors
///
/// Returns [`ProjectionError`] on the first construct without a B5 form.
pub fn project_unit(tcx: TyCtxt<'_>, pin: &Pin) -> Result<Vec<RawInstance>, ProjectionError> {
    let unit = project_unit_for_detection(tcx, pin);
    match unit.refusal {
        Some(error) => Err(error),
        None => Ok(unit.instances),
    }
}

#[derive(Default)]
pub(crate) struct ProjectedUnit {
    pub(crate) instances: Vec<RawInstance>,
    pub(crate) required: BTreeSet<Capability>,
    pub(crate) refusal: Option<ProjectionError>,
}

impl ProjectedUnit {
    fn refuse(&mut self, error: ProjectionError) {
        self.required.insert(error.capability().clone());
        self.refusal.get_or_insert(error);
    }

    fn collect(
        &mut self,
        projected: Result<(RawInstance, Vec<DefId>), ProjectionError>,
        seen: &mut BTreeSet<String>,
        imported_statics: &mut Vec<DefId>,
    ) {
        let (instance, imports) = match projected {
            Ok(item) => item,
            Err(error) => return self.refuse(error),
        };
        merge_imported_statics(imported_statics, imports);
        if seen.insert(instance.body.symbol.clone()) {
            self.instances.push(instance);
        }
    }
}

/// Collects requirements even when an independent item cannot be lowered.
pub(crate) fn project_unit_for_detection(tcx: TyCtxt<'_>, pin: &Pin) -> ProjectedUnit {
    let mut unit = ProjectedUnit::default();
    let mut seen = BTreeSet::new();
    let mut imported_statics = Vec::new();
    for cgu in tcx.collect_and_partition_mono_items(()).codegen_units {
        for (item, data) in cgu.items_in_deterministic_order(tcx) {
            let result = project_item(tcx, (item, data), pin, &mut unit.required);
            unit.collect(result, &mut seen, &mut imported_statics);
        }
    }
    if let Err(error) = append_import_static_slots(tcx, pin, &mut unit.instances, &imported_statics)
    {
        unit.refuse(error);
    }
    unit
}

fn merge_imported_statics(imported_statics: &mut Vec<DefId>, item_imports: Vec<DefId>) {
    for def_id in item_imports {
        if !imported_statics.contains(&def_id) {
            imported_statics.push(def_id);
        }
    }
}

fn append_import_static_slots(
    tcx: TyCtxt<'_>,
    pin: &Pin,
    instances: &mut Vec<RawInstance>,
    imported_statics: &[DefId],
) -> Result<(), ProjectionError> {
    for def_id in imported_statics {
        let slot = constant::project_import_static_slot(tcx, *def_id, pin)?;
        if instances
            .iter()
            .any(|instance| instance.body.symbol == slot.body.symbol)
        {
            return Err(ProjectionError::unknown(
                "imported static slot symbol collides with a mono item",
            ));
        }
        instances.push(slot);
    }
    Ok(())
}

/// Projects every monomorphic item of one codegen unit in deterministic order.
///
/// # Errors
///
/// Returns [`ProjectionError`] on the first construct without a B5 form.
pub fn project_cgu(
    tcx: TyCtxt<'_>,
    cgu_name: SpanSymbol,
    pin: &Pin,
) -> Result<Vec<RawInstance>, ProjectionError> {
    let cgu = tcx.codegen_unit(cgu_name);
    let items = cgu.items_in_deterministic_order(tcx);
    let mut instances = Vec::with_capacity(items.len());
    let mut imported_statics = Vec::new();
    for (item, data) in items {
        let (projected, item_imports) = project_mono_item(tcx, item, data, pin)?;
        merge_imported_statics(&mut imported_statics, item_imports);
        instances.push(projected);
    }
    append_import_static_slots(tcx, pin, &mut instances, &imported_statics)?;
    Ok(instances)
}

/// Projects one monomorphic function, shim or static item into a [`RawInstance`]
/// and records the foreign statics whose import slots it references.
///
/// # Errors
///
/// Returns [`ProjectionError`] when the item uses assembly or an unsupported representation.
pub fn project_mono_item<'tcx>(
    tcx: TyCtxt<'tcx>,
    item: MonoItem<'tcx>,
    data: MonoItemData,
    pin: &Pin,
) -> Result<(RawInstance, Vec<DefId>), ProjectionError> {
    project_item(tcx, (item, data), pin, &mut BTreeSet::new())
}

fn project_item<'tcx>(
    tcx: TyCtxt<'tcx>,
    (item, data): (MonoItem<'tcx>, MonoItemData),
    pin: &Pin,
    required: &mut BTreeSet<Capability>,
) -> Result<(RawInstance, Vec<DefId>), ProjectionError> {
    match item {
        MonoItem::Fn(instance) => {
            if matches!(
                instance.def,
                rustc_middle::ty::InstanceKind::Intrinsic(_)
                    | rustc_middle::ty::InstanceKind::LlvmIntrinsic(_)
                    | rustc_middle::ty::InstanceKind::Virtual(..)
            ) {
                return Err(ProjectionError::unknown("intrinsic or virtual mono item"));
            }
            let attrs = tcx.codegen_instance_attrs(instance.def);
            if attrs.flags.contains(CodegenFnAttrFlags::NAKED) {
                return Err(ProjectionError::construct(
                    "naked-asm",
                    "naked function requires assembly lowering",
                ));
            }
            let (linkage, visibility) = item_linkage_and_visibility(attrs.linkage, data)?;
            let meta = ItemMeta {
                symbol: tcx.symbol_name(instance).name.to_owned(),
                linkage,
                visibility,
                section: attrs.link_section.map(|sym| sym.as_str().to_owned()),
            };
            function::project_instance(tcx, instance, (meta, pin), required)
        }
        MonoItem::Static(def_id) => {
            let meta = static_meta(tcx, def_id, data)?;
            constant::project_static(tcx, def_id, meta, pin)
        }
        MonoItem::GlobalAsm(_) => Err(ProjectionError::construct(
            "global-asm",
            "module-level global_asm item cannot project to B5",
        )),
    }
}

fn static_meta(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    data: MonoItemData,
) -> Result<ItemMeta, ProjectionError> {
    let instance = rustc_middle::ty::Instance::mono(tcx, def_id);
    let attrs = tcx.codegen_fn_attrs(def_id);
    let (linkage, visibility) = item_linkage_and_visibility(attrs.linkage, data)?;
    Ok(ItemMeta {
        symbol: tcx.symbol_name(instance).name.to_owned(),
        linkage,
        visibility,
        section: attrs.link_section.map(|sym| sym.as_str().to_owned()),
    })
}

fn item_linkage_and_visibility(
    explicit: Option<HirLinkage>,
    data: MonoItemData,
) -> Result<(Linkage, Visibility), ProjectionError> {
    match explicit {
        Some(hir) => Ok((map_linkage(hir)?, map_visibility(data.visibility))),
        None if data.linkage == HirLinkage::Internal => Ok((Linkage::External, Visibility::Hidden)),
        None => Ok((map_linkage(data.linkage)?, map_visibility(data.visibility))),
    }
}

pub(super) fn map_linkage(linkage: HirLinkage) -> Result<Linkage, ProjectionError> {
    match linkage {
        HirLinkage::External => Ok(Linkage::External),
        HirLinkage::Internal => Ok(Linkage::Internal),
        HirLinkage::LinkOnceODR => Ok(Linkage::LinkOnceOdr),
        HirLinkage::WeakODR => Ok(Linkage::WeakOdr),
        HirLinkage::LinkOnceAny => Ok(Linkage::LinkOnceAny),
        HirLinkage::WeakAny | HirLinkage::ExternalWeak => Ok(Linkage::WeakAny),
        other @ HirLinkage::AvailableExternally => Err(ProjectionError::unknown(format!(
            "unsupported linkage {other:?}"
        ))),
    }
}

pub(super) fn map_visibility(visibility: MonoVisibility) -> Visibility {
    match visibility {
        MonoVisibility::Default => Visibility::Default,
        MonoVisibility::Hidden => Visibility::Hidden,
        MonoVisibility::Protected => Visibility::Protected,
    }
}
