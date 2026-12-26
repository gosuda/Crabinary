//! Per-instance interning tables for layouts, constants, allocations, symbols, files and ABIs.

use std::collections::HashMap;

use instance::abi::{AbiId, AbiRecord, AbiRecords};
use instance::body::{Body, BodyKind, Linkage, Symbol, SymbolId, SymbolKind, Visibility};
use instance::constant::{AllocId, Allocation, ConstId, Constant};
use instance::layout::{Layout, LayoutId, LayoutTable};
use instance::mir::SourceLoc;
use instance::record::RawInstance;
use receipt::keys::Pin;
use rustc_attr_ir::Linkage as HirLinkage;
use rustc_hir::def_id::DefId;
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::mir::interpret::AllocId as RustcAllocId;
use rustc_middle::ty::layout::LayoutCx;
use rustc_middle::ty::{self, Instance, Ty, TyCtxt, TypeFoldable};
use rustc_span::{
    FileName, Pos, RemapPathScopeComponents, SourceFile, SourceFileAndLine, Span, hygiene,
};

use super::{ProjectionError, target_descriptor};

/// Symbol metadata shared across functions, shims and statics.
pub(super) struct ItemMeta {
    pub(super) symbol: String,
    pub(super) linkage: Linkage,
    pub(super) visibility: Visibility,
    pub(super) section: Option<String>,
}

/// Mutable tables accumulated while projecting one B5 [`Body`].
pub(super) struct BodyTables<'tcx> {
    pub(super) tcx: TyCtxt<'tcx>,
    pub(super) typing_env: ty::TypingEnv<'tcx>,
    pub(super) layout_cx: LayoutCx<'tcx>,
    pub(super) layouts: Vec<Layout>,
    pub(super) layout_ids: HashMap<(Ty<'tcx>, Option<u32>), LayoutId>,
    pub(super) constants: Vec<Constant>,
    pub(super) allocations: Vec<Allocation>,
    pub(super) alloc_ids: HashMap<RustcAllocId, AllocId>,
    pub(super) symbols: Vec<Symbol>,
    pub(super) symbol_ids: HashMap<(String, u8, bool), SymbolId>,
    pub(super) files: Vec<String>,
    pub(super) file_ids: HashMap<String, u32>,
    pub(super) abis: Vec<AbiRecord>,
}

impl<'tcx> BodyTables<'tcx> {
    pub(super) fn new(tcx: TyCtxt<'tcx>) -> BodyTables<'tcx> {
        let typing_env = ty::TypingEnv::fully_monomorphized();
        BodyTables {
            tcx,
            typing_env,
            layout_cx: LayoutCx::new(tcx, typing_env),
            layouts: Vec::new(),
            layout_ids: HashMap::new(),
            constants: Vec::new(),
            allocations: Vec::new(),
            alloc_ids: HashMap::new(),
            symbols: Vec::new(),
            symbol_ids: HashMap::new(),
            files: Vec::new(),
            file_ids: HashMap::new(),
            abis: Vec::new(),
        }
    }

    pub(super) fn monomorphize<T>(&self, instance: Instance<'tcx>, value: T) -> T
    where
        T: TypeFoldable<TyCtxt<'tcx>> + Copy,
    {
        instance.instantiate_mir_and_normalize_erasing_regions(
            self.tcx,
            self.typing_env,
            ty::EarlyBinder::bind(self.tcx, value),
        )
    }

    pub(super) fn intern_symbol(
        &mut self,
        name: String,
        kind: SymbolKind,
        weak: bool,
    ) -> Result<SymbolId, ProjectionError> {
        let key = (name.clone(), symbol_kind_tag(kind), weak);
        if let Some(existing) = self.symbol_ids.get(&key) {
            return Ok(*existing);
        }
        let raw_id = u32::try_from(self.symbols.len())
            .map_err(|_| ProjectionError::unknown("symbol table overflow"))?;
        let id = SymbolId(raw_id);
        self.symbols.push(Symbol { name, kind, weak });
        self.symbol_ids.insert(key, id);
        Ok(id)
    }

    pub(super) fn intern_function_symbol(
        &mut self,
        instance: Instance<'tcx>,
    ) -> Result<SymbolId, ProjectionError> {
        let name = self.tcx.symbol_name(instance).name.to_owned();
        let attrs = self.tcx.codegen_instance_attrs(instance.def);
        let weak = matches!(
            attrs.linkage,
            Some(HirLinkage::ExternalWeak | HirLinkage::WeakAny | HirLinkage::WeakODR)
        );
        self.intern_symbol(name, SymbolKind::Function, weak)
    }

    pub(super) fn intern_static_symbol(
        &mut self,
        def_id: DefId,
    ) -> Result<SymbolId, ProjectionError> {
        let instance = Instance::mono(self.tcx, def_id);
        let name = self.tcx.symbol_name(instance).name.to_owned();
        let attrs = self.tcx.codegen_fn_attrs(def_id);
        let thread_local = attrs.flags.contains(CodegenFnAttrFlags::THREAD_LOCAL);
        let kind = if thread_local {
            SymbolKind::ThreadLocal
        } else {
            SymbolKind::Data
        };
        let weak = matches!(
            attrs.linkage,
            Some(HirLinkage::ExternalWeak | HirLinkage::WeakAny | HirLinkage::WeakODR)
        );
        self.intern_symbol(name, kind, weak)
    }

    pub(super) fn push_constant(&mut self, constant: Constant) -> Result<ConstId, ProjectionError> {
        if let Some(pos) = self.constants.iter().position(|item| *item == constant) {
            let index = u32::try_from(pos)
                .map_err(|_| ProjectionError::unknown("constant table overflow"))?;
            return Ok(ConstId(index));
        }
        let raw_id = u32::try_from(self.constants.len())
            .map_err(|_| ProjectionError::unknown("constant table overflow"))?;
        self.constants.push(constant);
        Ok(ConstId(raw_id))
    }

    pub(super) fn intern_abi(&mut self, record: AbiRecord) -> Result<AbiId, ProjectionError> {
        if let Some(pos) = self.abis.iter().position(|existing| *existing == record) {
            let index =
                u32::try_from(pos).map_err(|_| ProjectionError::unknown("ABI table overflow"))?;
            return Ok(AbiId(index));
        }
        let raw_id = u32::try_from(self.abis.len())
            .map_err(|_| ProjectionError::unknown("ABI table overflow"))?;
        self.abis.push(record);
        Ok(AbiId(raw_id))
    }

    pub(super) fn intern_file(&mut self, name: String) -> Result<u32, ProjectionError> {
        if let Some(existing) = self.file_ids.get(&name) {
            return Ok(*existing);
        }
        let index = u32::try_from(self.files.len())
            .map_err(|_| ProjectionError::unknown("file table overflow"))?;
        self.files.push(name.clone());
        self.file_ids.insert(name, index);
        Ok(index)
    }

    pub(super) fn source_loc(
        &mut self,
        function_span: Span,
        span: Span,
    ) -> Result<SourceLoc, ProjectionError> {
        let collapsed = hygiene::walk_chain_collapsed(span, function_span);
        if collapsed.is_dummy() {
            let file = self.intern_file("<synthetic>".to_owned())?;
            return Ok(SourceLoc {
                file,
                line: 1,
                column: 1,
            });
        }
        match self.tcx.sess.source_map().lookup_line(collapsed.lo()) {
            Ok(SourceFileAndLine { sf, line }) => self.loc_in_file(&sf, line, collapsed),
            Err(sf) => {
                let file = self.intern_file(source_file_label(&sf))?;
                Ok(SourceLoc {
                    file,
                    line: 1,
                    column: 1,
                })
            }
        }
    }

    fn loc_in_file(
        &mut self,
        sf: &SourceFile,
        line: usize,
        span: Span,
    ) -> Result<SourceLoc, ProjectionError> {
        let file = self.intern_file(source_file_label(sf))?;
        let line_one = u32::try_from(line)
            .ok()
            .and_then(|val| val.checked_add(1))
            .unwrap_or(1);
        let line_pos = sf.lines().get(line).map_or(0, Pos::to_u32);
        let rel = sf.relative_position(span.lo()).to_u32();
        let col_zero = rel.saturating_sub(line_pos);
        Ok(SourceLoc {
            file,
            line: line_one,
            column: col_zero.saturating_add(1),
        })
    }

    pub(super) fn into_raw_instance(
        self,
        pin: &Pin,
        kind: BodyKind,
        meta: ItemMeta,
    ) -> RawInstance {
        let target = target_descriptor(self.tcx.sess);
        let comp_dir = self
            .tcx
            .sess
            .opts
            .working_dir
            .path(RemapPathScopeComponents::DEBUGINFO)
            .to_string_lossy()
            .into_owned();
        let body = Body {
            kind,
            symbol: meta.symbol,
            linkage: meta.linkage,
            visibility: meta.visibility,
            section: meta.section,
            layouts: LayoutTable(self.layouts),
            constants: self.constants,
            allocations: self.allocations,
            symbols: self.symbols,
            comp_dir,
            files: self.files,
            target,
        };
        RawInstance {
            pin: *pin,
            body,
            abis: AbiRecords(self.abis),
        }
    }
}

fn symbol_kind_tag(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Function => 0,
        SymbolKind::Data => 1,
        SymbolKind::ThreadLocal => 2,
    }
}

fn source_file_label(sf: &SourceFile) -> String {
    match &sf.name {
        FileName::Real(real) => real
            .path(RemapPathScopeComponents::DEBUGINFO)
            .to_string_lossy()
            .into_owned(),
        other => other.prefer_remapped_unconditionally().to_string(),
    }
}
