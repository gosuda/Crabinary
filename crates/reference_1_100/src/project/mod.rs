//! Projection of monomorphic reference items to B5 instance bodies (S1 task 10).

pub mod abi;
pub mod constant;
mod error;
pub mod layout;
pub mod mir;
mod params;

use std::collections::{BTreeMap, HashMap};

use rustc_hir::def_id::DefId;
use rustc_middle::mono::{MonoItem, MonoItemData, Visibility as RefVisibility};
use rustc_middle::ty::{self, TyCtxt, TypingEnv};
use rustc_target::spec::RelocModel;

use instance::abi::AbiRecord;
use instance::body::{
    Body, BodyKind, Code, Linkage, StaticData, Symbol, TargetDescriptor, Visibility,
};
use instance::constant::{Allocation, Constant};
use instance::layout::Layout;
use instance::record::RawInstance;
use receipt::keys::Pin;

pub use error::ProjectError;

/// The per-instance tables being filled during projection.
#[derive(Default)]
pub(super) struct Tables {
    pub layouts: Vec<Layout>,
    pub constants: Vec<Constant>,
    pub allocations: Vec<Allocation>,
    pub symbols: Vec<Symbol>,
    pub abis: Vec<AbiRecord>,
    pub files: Vec<String>,
}

/// The projection state for one compiler session.
pub(super) struct Projection<'tcx> {
    pub tcx: TyCtxt<'tcx>,
    pub pin: Pin,
    pub layout_cache: HashMap<rustc_middle::ty::Ty<'tcx>, instance::layout::LayoutId>,
}

fn linkage_of(linkage: rustc_attr_ir::Linkage) -> Result<Linkage, ProjectError> {
    match linkage {
        rustc_attr_ir::Linkage::External => Ok(Linkage::External),
        rustc_attr_ir::Linkage::Internal => Ok(Linkage::Internal),
        rustc_attr_ir::Linkage::LinkOnceODR => Ok(Linkage::LinkOnceOdr),
        rustc_attr_ir::Linkage::WeakODR => Ok(Linkage::WeakOdr),
        rustc_attr_ir::Linkage::LinkOnceAny => Ok(Linkage::LinkOnceAny),
        rustc_attr_ir::Linkage::WeakAny | rustc_attr_ir::Linkage::ExternalWeak => {
            Ok(Linkage::WeakAny)
        }
        rustc_attr_ir::Linkage::AvailableExternally | rustc_attr_ir::Linkage::Common => {
            Err(ProjectError::Unsupported("linkage"))
        }
    }
}

fn visibility_of(visibility: RefVisibility) -> Visibility {
    match visibility {
        RefVisibility::Default => Visibility::Default,
        RefVisibility::Hidden => Visibility::Hidden,
        RefVisibility::Protected => Visibility::Protected,
    }
}

impl<'tcx> Projection<'tcx> {
    fn new(tcx: TyCtxt<'tcx>, pin: Pin) -> Projection<'tcx> {
        Projection {
            tcx,
            pin,
            layout_cache: HashMap::new(),
        }
    }

    fn target(&self) -> TargetDescriptor {
        let sess = &self.tcx.sess;
        let mut features: Vec<String> = self
            .tcx
            .sess
            .internal_target_features
            .iter()
            .map(ToString::to_string)
            .collect();
        features.sort();
        features.dedup();
        let cpu = sess
            .opts
            .cg
            .target_cpu
            .clone()
            .unwrap_or_else(|| sess.target.cpu.to_string());
        TargetDescriptor {
            triple: sess.target.llvm_target.to_string(),
            cpu,
            features,
            pic: matches!(sess.relocation_model(), RelocModel::Pic | RelocModel::Pie),
        }
    }

    fn project_item(
        &mut self,
        tables: &mut Tables,
        item: MonoItem<'tcx>,
        data: MonoItemData,
    ) -> Result<RawInstance, ProjectError> {
        match item {
            MonoItem::Fn(instance) => self.project_fn(tables, instance, data),
            MonoItem::Static(did) => self.project_static(tables, did, data),
            MonoItem::GlobalAsm(_) => Err(ProjectError::Unsupported("global-asm")),
        }
    }

    fn base_body(
        &self,
        tables: &mut Tables,
        data: MonoItemData,
        body: BodyKind,
        symbol: String,
    ) -> Result<Body, ProjectError> {
        Ok(Body {
            kind: body,
            symbol,
            linkage: linkage_of(data.linkage)?,
            visibility: visibility_of(data.visibility),
            section: None,
            layouts: instance::layout::LayoutTable(std::mem::take(&mut tables.layouts)),
            constants: std::mem::take(&mut tables.constants),
            allocations: std::mem::take(&mut tables.allocations),
            symbols: std::mem::take(&mut tables.symbols),
            files: std::mem::take(&mut tables.files),
            target: self.target(),
        })
    }

    fn project_fn(
        &mut self,
        tables: &mut Tables,
        instance: ty::Instance<'tcx>,
        data: MonoItemData,
    ) -> Result<RawInstance, ProjectError> {
        if matches!(
            instance.def,
            ty::InstanceKind::Intrinsic(_)
                | ty::InstanceKind::LlvmIntrinsic(..)
                | ty::InstanceKind::Virtual(..)
        ) {
            return Err(ProjectError::Unsupported("intrinsic or virtual function"));
        }
        let typing_env = TypingEnv::fully_monomorphized();
        let abi = self
            .tcx
            .fn_abi_of_instance(typing_env.as_query_input((instance, ty::List::empty())))
            .map_err(|error| ProjectError::Reference(format!("function ABI: {error:?}")))?;
        let abi_id = self.abi_id(&mut tables.layouts, &mut tables.abis, abi)?;
        let mir = self.tcx.instance_mir(instance.def);
        let mut body = instance.instantiate_mir_and_normalize_erasing_regions(
            self.tcx,
            typing_env,
            ty::EarlyBinder::bind(self.tcx, mir.clone()),
        );
        let tracked = instance.def.requires_caller_location(self.tcx);
        let caller = params::abi_params(self.tcx, &mut body, tracked)
            .map(|local| instance::mir::LocalId(local.as_u32()));
        let (locals, arg_count, blocks) = self.convert_code(tables, instance, &body, caller)?;
        let code = Code {
            abi: abi_id,
            locals,
            arg_count,
            blocks,
        };
        let kind = if matches!(instance.def, ty::InstanceKind::Item(_)) {
            BodyKind::Function(code)
        } else {
            BodyKind::Shim(code)
        };
        let symbol = self.tcx.symbol_name(instance).name.to_owned();
        let body = self.base_body(tables, data, kind, symbol)?;
        Ok(RawInstance {
            pin: self.pin,
            abis: instance::abi::AbiRecords(std::mem::take(&mut tables.abis)),
            body,
        })
    }

    fn project_static(
        &mut self,
        tables: &mut Tables,
        did: DefId,
        data: MonoItemData,
    ) -> Result<RawInstance, ProjectError> {
        let instance = ty::Instance::mono(self.tcx, did);
        let ty = instance.ty(self.tcx, TypingEnv::fully_monomorphized());
        let _layout = self.layout_id(&mut tables.layouts, ty)?;
        let alloc = self.static_allocation(tables, did)?;
        let thread_local = self.tcx.is_thread_local_static(did);
        let symbol = self.tcx.symbol_name(instance).name.to_owned();
        let static_data = StaticData {
            alloc,
            thread_local,
        };
        let body = self.base_body(tables, data, BodyKind::Static(static_data), symbol)?;
        Ok(RawInstance {
            pin: self.pin,
            abis: instance::abi::AbiRecords(std::mem::take(&mut tables.abis)),
            body,
        })
    }
}

/// Projects every monomorphic item of one crate to B5.
///
/// # Errors
///
/// A reference query failed or a construct has no B5 projection.
pub fn project_crate(tcx: TyCtxt<'_>, pin: Pin) -> Result<Vec<RawInstance>, ProjectError> {
    let mut projection = Projection::new(tcx, pin);
    let partitions = tcx.collect_and_partition_mono_items(());
    let mut items = BTreeMap::new();
    for unit in partitions.codegen_units {
        for (item, data) in unit.items() {
            let name = item.symbol_name(tcx).name.to_owned();
            items.entry(name).or_insert((*item, *data));
        }
    }
    let mut instances = Vec::with_capacity(items.len());
    for (item, data) in items.into_values() {
        projection.layout_cache.clear();
        let mut tables = Tables::default();
        instances.push(projection.project_item(&mut tables, item, data)?);
    }
    Ok(instances)
}
