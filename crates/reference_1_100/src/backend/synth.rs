//! B5 instances for compiler-made functions outside the monomorphic item set.
//!
//! The reference backend emits the allocator shim and the `main` wrapper
//! itself, so the projection never sees them. Their layouts and call ABIs
//! still come from the pinned compiler queries.

use rustc_abi::{BackendRepr, CanonAbi, Primitive};
use rustc_hir::Safety;
use rustc_middle::ty::layout::TyAndLayout;
use rustc_middle::ty::{self, Ty, TyCtxt, TypingEnv};
use rustc_target::callconv::{ArgAbi as RefArgAbi, ArgExtension, FnAbi, PassMode as RefPassMode};

use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::Constant;
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{Block, SourceLoc};
use instance::record::RawInstance;
use instance::terminator::{Terminator, TerminatorKind};
use receipt::keys::Pin;

pub(super) const LOC: SourceLoc = SourceLoc {
    file: 0,
    line: 1,
    column: 1,
};

/// What every synthesized instance takes from the projected crate.
pub(super) struct Template {
    pub pin: Pin,
    pub target: TargetDescriptor,
    pub file: String,
}

/// The tables of one synthesized instance.
pub(super) struct Synth<'tcx> {
    pub tcx: TyCtxt<'tcx>,
    layouts: Vec<Layout>,
    abis: Vec<AbiRecord>,
    symbols: Vec<Symbol>,
}

/// The function body of one synthesized instance.
pub(super) struct Function {
    pub symbol: String,
    pub abi: AbiId,
    pub locals: Vec<LayoutId>,
    pub constants: Vec<Constant>,
    pub blocks: Vec<Block>,
}

pub(super) fn block(kind: TerminatorKind) -> Block {
    Block {
        statements: Vec::new(),
        terminator: Terminator { loc: LOC, kind },
        cleanup: false,
    }
}

fn index(len: usize) -> Option<u32> {
    u32::try_from(len).ok()
}

fn scalar_of(primitive: Primitive) -> Option<Scalar> {
    match primitive {
        Primitive::Int(integer, signed) => Some(Scalar::Int {
            bits: integer.size().bits().try_into().ok()?,
            signed,
        }),
        Primitive::Pointer(_) => Some(Scalar::Pointer),
        Primitive::Float(_) => None,
    }
}

fn shape_of(layout: &TyAndLayout<'_>) -> Option<(Repr, Fields, Variants)> {
    let single = Variants::Single {
        index: 0,
        discriminant: 0,
    };
    match layout.backend_repr {
        BackendRepr::Scalar(value) => Some((
            Repr::Scalar(scalar_of(value.primitive())?),
            Fields::Primitive,
            single,
        )),
        BackendRepr::Memory { .. } if layout.ty.is_unit() => Some((
            Repr::Memory(Tail::Sized),
            Fields::Offsets(Vec::new()),
            single,
        )),
        BackendRepr::Memory { .. } if layout.ty.is_never() => Some((
            Repr::Memory(Tail::Sized),
            Fields::Primitive,
            Variants::Empty,
        )),
        _ => None,
    }
}

impl<'tcx> Synth<'tcx> {
    pub(super) fn new(tcx: TyCtxt<'tcx>) -> Synth<'tcx> {
        Synth {
            tcx,
            layouts: Vec::new(),
            abis: Vec::new(),
            symbols: Vec::new(),
        }
    }

    /// The layout of a scalar, pointer, `()` or `!` type.
    pub(super) fn layout(&mut self, ty: Ty<'tcx>) -> Option<LayoutId> {
        let layout = self
            .tcx
            .layout_of(TypingEnv::fully_monomorphized().as_query_input(ty))
            .ok()?;
        let (repr, fields, variants) = shape_of(&layout)?;
        let pointee = match *ty.kind() {
            ty::RawPtr(inner, _) => Some(self.layout(inner)?),
            _ => None,
        };
        let record = Layout {
            size: layout.size.bytes(),
            align: layout.align.abi.bytes(),
            repr,
            fields,
            variants,
            pointee,
        };
        if let Some(found) = self.layouts.iter().position(|known| *known == record) {
            return index(found).map(LayoutId);
        }
        self.layouts.push(record);
        index(self.layouts.len() - 1).map(LayoutId)
    }

    fn arg(&mut self, arg: &RefArgAbi<'tcx, Ty<'tcx>>) -> Option<ArgAbi> {
        let mode = match &arg.mode {
            RefPassMode::Ignore => PassMode::Ignore,
            RefPassMode::Direct(attrs) => PassMode::Direct(match attrs.arg_ext {
                ArgExtension::None => Extension::None,
                ArgExtension::Zext => Extension::Zero,
                ArgExtension::Sext => Extension::Sign,
            }),
            _ => return None,
        };
        Some(ArgAbi {
            layout: self.layout(arg.layout.ty)?,
            mode,
        })
    }

    /// Adds a pinned call ABI whose values are all scalars.
    pub(super) fn abi(&mut self, abi: &FnAbi<'tcx, Ty<'tcx>>) -> Option<AbiId> {
        let convention = match abi.conv {
            CanonAbi::Rust => Convention::Rust,
            CanonAbi::C => Convention::C,
            _ => return None,
        };
        let args = abi
            .args
            .iter()
            .map(|arg| self.arg(arg))
            .collect::<Option<Vec<_>>>()?;
        let fixed_count = if abi.c_variadic {
            abi.fixed_count
        } else {
            index(args.len())?
        };
        let promoted = instance::abi::promotions(&self.layouts, &args, fixed_count);
        let record = AbiRecord {
            convention,
            fixed_count,
            promoted,
            args,
            ret: self.arg(&abi.ret)?,
            variadic: abi.c_variadic,
            can_unwind: abi.can_unwind,
        };
        self.abis.push(record);
        index(self.abis.len() - 1).map(AbiId)
    }

    /// Adds the ABI of an `extern "C-unwind"` signature.
    pub(super) fn c_abi(&mut self, inputs: &[Ty<'tcx>], output: Ty<'tcx>) -> Option<AbiId> {
        let kind = ty::FnSigKind::default()
            .set_abi(rustc_abi::ExternAbi::C { unwind: true })
            .set_safety(Safety::Unsafe);
        let sig = self.tcx.mk_fn_sig(inputs.iter().copied(), output, kind);
        let query = (ty::Binder::dummy(sig), ty::List::empty());
        let abi = self
            .tcx
            .fn_abi_of_fn_ptr(TypingEnv::fully_monomorphized().as_query_input(query))
            .ok()?;
        self.abi(abi)
    }

    pub(super) fn record(&self, id: AbiId) -> Option<&AbiRecord> {
        self.abis.get(usize::try_from(id.0).ok()?)
    }

    pub(super) fn function_symbol(&mut self, name: String) -> Option<SymbolId> {
        let id = index(self.symbols.len()).map(SymbolId)?;
        self.symbols.push(Symbol {
            name,
            kind: SymbolKind::Function,
            weak: false,
        });
        Some(id)
    }

    /// The instance of one globally visible function.
    pub(super) fn finish(self, function: Function, template: &Template) -> Option<RawInstance> {
        let arg_count = index(self.record(function.abi)?.args.len())?;
        let code = Code {
            abi: function.abi,
            locals: function.locals,
            arg_count,
            blocks: function.blocks,
        };
        Some(RawInstance {
            pin: template.pin,
            abis: AbiRecords(self.abis),
            body: Body {
                kind: BodyKind::Shim(code),
                symbol: function.symbol,
                linkage: Linkage::External,
                visibility: Visibility::Default,
                section: None,
                layouts: LayoutTable(self.layouts),
                constants: function.constants,
                allocations: Vec::new(),
                symbols: self.symbols,
                files: vec![template.file.clone()],
                target: template.target.clone(),
            },
        })
    }
}
