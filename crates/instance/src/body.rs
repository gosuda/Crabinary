//! The instance body: its symbol, tables, target and code.

use crate::abi::AbiId;
use crate::constant::{AllocId, Allocation, ConstId, Constant};
use crate::layout::{LayoutId, LayoutTable};
use crate::mir::{Block, BlockId, LocalId, Operand, Place};
use crate::wire::{wire_enum, wire_newtype, wire_struct};

/// The index of a referenced symbol in a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolId(pub u32);

/// The B5 form of one monomorphic function, static or shim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    /// Function, shim or static, with its content.
    pub kind: BodyKind,
    /// The defined symbol name.
    pub symbol: String,
    /// The symbol linkage.
    pub linkage: Linkage,
    /// The symbol visibility.
    pub visibility: Visibility,
    /// The `link_section`, when set.
    pub section: Option<String>,
    /// Every layout the instance names.
    pub layouts: LayoutTable,
    /// The constants that operands name.
    pub constants: Vec<Constant>,
    /// The memory of constants, vtables and the static itself.
    pub allocations: Vec<Allocation>,
    /// The symbols that the instance references.
    pub symbols: Vec<Symbol>,
    /// The compilation directory that relative `files` entries resolve against.
    pub comp_dir: String,
    /// The source file names that [`crate::mir::SourceLoc`] names.
    pub files: Vec<String>,
    /// The target the instance was built for.
    pub target: TargetDescriptor,
}

impl Body {
    /// The constant with this index.
    #[must_use]
    pub fn constant(&self, id: ConstId) -> Option<&Constant> {
        self.constants.get(usize::try_from(id.0).ok()?)
    }

    /// The allocation with this index.
    #[must_use]
    pub fn allocation(&self, id: AllocId) -> Option<&Allocation> {
        self.allocations.get(usize::try_from(id.0).ok()?)
    }

    /// The referenced symbol with this index.
    #[must_use]
    pub fn symbol_ref(&self, id: SymbolId) -> Option<&Symbol> {
        self.symbols.get(usize::try_from(id.0).ok()?)
    }

    /// The code of a function or shim.
    #[must_use]
    pub fn code(&self) -> Option<&Code> {
        match &self.kind {
            BodyKind::Function(code) | BodyKind::Shim(code) => Some(code),
            BodyKind::Static(_) => None,
        }
    }
}

/// The instance kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodyKind {
    /// A monomorphic function or closure.
    Function(Code),
    /// A compiler-made function, for example drop glue or a vtable shim.
    Shim(Code),
    /// A static item.
    Static(StaticData),
}

/// The code of a function.
///
/// Local 0 is the return place. Locals `1..=arg_count` are the arguments, one
/// per argument of the ABI record: the producer untuples `rust-call` spread
/// arguments and appends the `track_caller` location. Block 0 is the entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    /// The ABI record of the function itself.
    pub abi: AbiId,
    /// The type of each local.
    pub locals: Vec<LayoutId>,
    /// The argument count.
    pub arg_count: u32,
    /// The basic blocks.
    pub blocks: Vec<Block>,
}

impl Code {
    /// The type of a local.
    #[must_use]
    pub fn local(&self, id: LocalId) -> Option<LayoutId> {
        self.locals.get(usize::try_from(id.0).ok()?).copied()
    }

    /// The block with this index.
    #[must_use]
    pub fn block(&self, id: BlockId) -> Option<&Block> {
        self.blocks.get(usize::try_from(id.0).ok()?)
    }

    /// The type of a place: the type of its last projection, else of its local.
    #[must_use]
    pub fn place_layout(&self, place: &Place) -> Option<LayoutId> {
        match place.projection.last() {
            Some(projection) => Some(projection.layout),
            None => self.local(place.local),
        }
    }

    /// The type of an operand.
    #[must_use]
    pub fn operand_layout(&self, body: &Body, operand: &Operand) -> Option<LayoutId> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.place_layout(place),
            Operand::Constant(id) => body.constant(*id).map(|constant| constant.layout),
        }
    }
}

/// A static item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaticData {
    /// Its initial memory.
    pub alloc: AllocId,
    /// Whether it is `#[thread_local]`.
    pub thread_local: bool,
}

/// A symbol linkage, with the meaning of the reference compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Linkage {
    /// Visible to other objects.
    External,
    /// Local to its object.
    Internal,
    /// Weak, discardable; all definitions are equal.
    LinkOnceOdr,
    /// Weak; all definitions are equal.
    WeakOdr,
    /// Weak, discardable.
    LinkOnceAny,
    /// Weak.
    WeakAny,
}

/// A symbol visibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Default visibility.
    Default,
    /// Hidden from other modules.
    Hidden,
    /// Protected from preemption.
    Protected,
}

/// A referenced symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// The symbol name.
    pub name: String,
    /// What the symbol names.
    pub kind: SymbolKind,
    /// Whether the reference is weak.
    pub weak: bool,
}

/// What a symbol names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// A function.
    Function,
    /// A static or other data object.
    Data,
    /// A thread-local data object.
    ThreadLocal,
}

/// The target facts that code generation needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetDescriptor {
    /// The target triple.
    pub triple: String,
    /// The target CPU.
    pub cpu: String,
    /// The enabled target features.
    pub features: Vec<String>,
    /// Whether code is position independent.
    pub pic: bool,
}

wire_newtype!(SymbolId);
wire_struct!(Body {
    kind,
    symbol,
    linkage,
    visibility,
    section,
    layouts,
    constants,
    allocations,
    symbols,
    comp_dir,
    files,
    target
});
wire_struct!(Code {
    abi,
    locals,
    arg_count,
    blocks
});
wire_struct!(StaticData {
    alloc,
    thread_local
});
wire_struct!(Symbol { name, kind, weak });
wire_struct!(TargetDescriptor {
    triple,
    cpu,
    features,
    pic
});
wire_enum!(BodyKind { 0 => Function(code), 1 => Shim(code), 2 => Static(data) });
wire_enum!(Linkage {
    0 => External,
    1 => Internal,
    2 => LinkOnceOdr,
    3 => WeakOdr,
    4 => LinkOnceAny,
    5 => WeakAny,
});
wire_enum!(Visibility { 0 => Default, 1 => Hidden, 2 => Protected });
wire_enum!(SymbolKind { 0 => Function, 1 => Data, 2 => ThreadLocal });
