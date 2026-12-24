//! The parameter locals of a body in ABI order. B5 wants locals `1..=arg_count`
//! to be one per ABI argument, so `rust-call` spread fields and the
//! `track_caller` location become parameters after the declared arguments.

use rustc_abi::FieldIdx;
use rustc_middle::mir::visit::{MutVisitor, PlaceContext};
use rustc_middle::mir::{
    Body as MirBody, Local, LocalDecl, Location, Operand, Place, Rvalue, START_BLOCK, SourceInfo,
    Statement, StatementKind, WithRetag,
};
use rustc_middle::ty::{self, Ty, TyCtxt};

/// Moves every local from `first` on up by `count`.
struct Shift<'tcx> {
    tcx: TyCtxt<'tcx>,
    first: Local,
    count: usize,
}

impl<'tcx> MutVisitor<'tcx> for Shift<'tcx> {
    fn tcx(&self) -> TyCtxt<'tcx> {
        self.tcx
    }

    fn visit_local(&mut self, local: &mut Local, _: PlaceContext, _: Location) {
        if *local >= self.first {
            *local = Local::from_usize(local.as_usize() + self.count);
        }
    }
}

/// Rewrites `body` to one local per ABI argument. Returns the location local of
/// a `track_caller` body.
pub(super) fn abi_params<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mut MirBody<'tcx>,
    tracked: bool,
) -> Option<Local> {
    let spread = body.spread_arg.take();
    let fields = spread.map_or_else(Vec::new, |local| tuple_fields(body.local_decls[local].ty));
    if spread.is_none() && !tracked {
        return None;
    }
    let first = spread.unwrap_or_else(|| Local::from_usize(body.arg_count + 1));
    let inserted = fields.len() + usize::from(tracked);
    Shift {
        tcx,
        first,
        count: inserted,
    }
    .visit_body_preserves_cfg(body);
    insert_locals(tcx, body, (first, &fields), tracked);
    if spread.is_some() {
        rebuild_tuple(tcx, body, (first, inserted), &fields);
    }
    body.arg_count = first.as_usize() - 1 + inserted;
    tracked.then(|| Local::from_usize(first.as_usize() + fields.len()))
}

fn tuple_fields(ty: Ty<'_>) -> Vec<Ty<'_>> {
    match ty.kind() {
        ty::Tuple(fields) => fields.to_vec(),
        _ => Vec::new(),
    }
}

/// Declares the spread field parameters, then the location, at `first`.
fn insert_locals<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mut MirBody<'tcx>,
    (first, fields): (Local, &[Ty<'tcx>]),
    tracked: bool,
) {
    let span = body.span;
    let location = tracked.then(|| tcx.caller_location_ty());
    let added = fields
        .iter()
        .copied()
        .chain(location)
        .map(|ty| LocalDecl::new(ty, span));
    let at = first.as_usize();
    body.local_decls.raw.splice(at..at, added);
}

/// Assigns each spread field parameter to its tuple field at entry. The tuple
/// local now follows the inserted parameters.
fn rebuild_tuple<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mut MirBody<'tcx>,
    (first, inserted): (Local, usize),
    fields: &[Ty<'tcx>],
) {
    let tuple = Place::from(Local::from_usize(first.as_usize() + inserted));
    let source_info = SourceInfo::outermost(body.span);
    let assigns = fields.iter().enumerate().map(|(index, ty)| {
        let field = tcx.mk_place_field(tuple, FieldIdx::from_usize(index), *ty);
        let parameter = Place::from(Local::from_usize(first.as_usize() + index));
        let value = Rvalue::Use(Operand::Move(parameter), WithRetag::Yes);
        Statement::new(source_info, StatementKind::Assign(Box::new((field, value))))
    });
    let entry = &mut body.basic_blocks.as_mut_preserves_cfg()[START_BLOCK];
    entry.statements.splice(0..0, assigns);
}
