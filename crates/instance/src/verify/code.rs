//! Checks of the locals, statements and terminators of a function body.

use super::VerifyError;
use super::tables::{all_layouts, layout};
use super::types::Types;
use crate::abi::{AbiId, AbiRecord, AbiRecords};
use crate::body::{Body, Code};
use crate::layout::{LayoutId, Repr, Scalar, Tail, Variants};
use crate::mir::{Block, BlockId, LocalId, Operand, Place, SourceLoc, Statement, StatementKind};
use crate::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};

pub(super) fn check(body: &Body, abis: &AbiRecords, code: &Code) -> Result<(), VerifyError> {
    let types = Types { body, code };
    let checker = Checker { types, abis };
    checker.signature()?;
    if code.blocks.is_empty() {
        return Err(VerifyError::Block(BlockId(0)));
    }
    code.blocks
        .iter()
        .try_for_each(|block| checker.block(block))
}

struct Checker<'a> {
    types: Types<'a>,
    abis: &'a AbiRecords,
}

impl<'a> Checker<'a> {
    fn abi(&self, id: AbiId) -> Result<&'a AbiRecord, VerifyError> {
        self.abis.get(id).ok_or(VerifyError::Abi(id))
    }

    fn signature(&self) -> Result<(), VerifyError> {
        let code = self.types.code;
        all_layouts(&self.types.body.layouts, code.locals.iter().copied())?;
        let abi = self.abi(code.abi)?;
        let count = usize::try_from(code.arg_count).unwrap_or(usize::MAX);
        if count != abi.args.len() {
            return Err(VerifyError::ArgumentCount {
                expected: abi.args.len(),
                found: count,
            });
        }
        let ret = self.local(LocalId(0))?;
        self.types.expect(ret, abi.ret.layout)?;
        (1..).zip(&abi.args).try_for_each(|(index, arg)| {
            let local = self.local(LocalId(index))?;
            self.types.expect(local, arg.layout)
        })
    }

    fn local(&self, id: LocalId) -> Result<LayoutId, VerifyError> {
        self.types.code.local(id).ok_or(VerifyError::Local(id))
    }

    fn block(&self, block: &Block) -> Result<(), VerifyError> {
        block
            .statements
            .iter()
            .try_for_each(|statement| self.statement(statement))?;
        self.terminator(&block.terminator)
    }

    fn loc(&self, loc: SourceLoc) -> Result<(), VerifyError> {
        usize::try_from(loc.file)
            .ok()
            .filter(|file| *file < self.types.body.files.len())
            .map(drop)
            .ok_or(VerifyError::File(loc.file))
    }

    fn statement(&self, statement: &Statement) -> Result<(), VerifyError> {
        self.loc(statement.loc)?;
        match &statement.kind {
            StatementKind::Assign { place, value } => self
                .types
                .place(place)
                .and_then(|destination| self.types.rvalue(destination, value)),
            StatementKind::SetDiscriminant { place, variant } => {
                self.set_discriminant(place, *variant)
            }
            StatementKind::Assume(operand) => self.operands([operand]),
            StatementKind::CopyNonOverlapping {
                source,
                destination,
                count,
            } => self.copy_non_overlapping(source, destination, count),
        }
    }

    fn set_discriminant(&self, place: &Place, variant: u32) -> Result<(), VerifyError> {
        let id = self.types.place(place)?;
        let layout = layout(&self.types.body.layouts, id)?;
        let fits = match &layout.variants {
            Variants::Empty => false,
            Variants::Single { .. } => true,
            Variants::Multiple { variants, .. } => {
                usize::try_from(variant).is_ok_and(|variant| variant < variants.len())
            }
        };
        if fits {
            Ok(())
        } else {
            Err(VerifyError::Variant(id))
        }
    }

    fn copy_non_overlapping(
        &self,
        source: &Operand,
        destination: &Operand,
        count: &Operand,
    ) -> Result<(), VerifyError> {
        let src_id = self.types.operand(source)?;
        let dst_id = self.types.operand(destination)?;
        let count_id = self.types.operand(count)?;
        let (src_bytes, src_pointee) = self.thin_sized_pointee(src_id)?;
        let (dst_bytes, dst_pointee) = self.thin_sized_pointee(dst_id)?;
        if src_bytes != dst_bytes {
            return Err(VerifyError::TypeMismatch {
                destination: dst_id,
            });
        }
        self.types.expect(dst_pointee, src_pointee)?;
        self.check_copy_count(count_id, src_bytes)
    }

    fn check_copy_count(&self, count_id: LayoutId, ptr_bytes: u64) -> Result<(), VerifyError> {
        let count_layout = layout(&self.types.body.layouts, count_id)?;
        let fits = matches!(
            count_layout.repr,
            Repr::Scalar(Scalar::Int { bits, signed: false })
                if u64::from(bits) == ptr_bytes.saturating_mul(8)
        );
        if fits {
            Ok(())
        } else {
            Err(VerifyError::TypeMismatch {
                destination: count_id,
            })
        }
    }

    fn thin_sized_pointee(&self, ptr_id: LayoutId) -> Result<(u64, LayoutId), VerifyError> {
        let ptr = layout(&self.types.body.layouts, ptr_id)?;
        let (Repr::Scalar(Scalar::Pointer), 4 | 8, Some(pointee_id)) =
            (&ptr.repr, ptr.size, ptr.pointee)
        else {
            return Err(VerifyError::TypeMismatch {
                destination: ptr_id,
            });
        };
        let pointee = layout(&self.types.body.layouts, pointee_id)?;
        if matches!(pointee.repr, Repr::Memory(Tail::Slice | Tail::TraitObject)) {
            return Err(VerifyError::TypeMismatch {
                destination: ptr_id,
            });
        }
        Ok((ptr.size, pointee_id))
    }

    fn operands<const N: usize>(&self, operands: [&Operand; N]) -> Result<(), VerifyError> {
        operands
            .into_iter()
            .try_for_each(|operand| self.types.operand(operand).map(drop))
    }

    fn jump(&self, target: BlockId) -> Result<(), VerifyError> {
        self.types
            .code
            .block(target)
            .map(drop)
            .ok_or(VerifyError::Block(target))
    }

    fn terminator(&self, terminator: &Terminator) -> Result<(), VerifyError> {
        self.loc(terminator.loc)?;
        match &terminator.kind {
            TerminatorKind::Goto(target) => self.jump(*target),
            TerminatorKind::Switch {
                value,
                cases,
                otherwise,
            } => {
                self.operands([value])?;
                let mut targets = cases.iter().map(|case| case.target).chain([*otherwise]);
                targets.try_for_each(|target| self.jump(target))
            }
            TerminatorKind::Return | TerminatorKind::Unreachable | TerminatorKind::Resume => Ok(()),
            TerminatorKind::Abort(symbol) => self.types.symbol(*symbol),
            TerminatorKind::Call {
                callee,
                args,
                destination,
                target,
                unwind,
            } => {
                self.call(callee, args, destination)?;
                target.map_or(Ok(()), |target| self.jump(target))?;
                self.unwind(*unwind)
            }
        }
    }

    fn call(
        &self,
        callee: &Callee,
        args: &[Operand],
        destination: &Place,
    ) -> Result<(), VerifyError> {
        let destination = self.types.place(destination)?;
        let types = args
            .iter()
            .map(|arg| self.types.operand(arg))
            .collect::<Result<Vec<_>, _>>()?;
        match callee {
            Callee::Direct { symbol, abi } => self
                .types
                .symbol(*symbol)
                .and_then(|()| self.matches_abi(*abi, &types, destination)),
            Callee::Indirect { pointer, abi } => self
                .operands([pointer])
                .and_then(|()| self.matches_abi(*abi, &types, destination)),
            Callee::Intrinsic { type_args, .. } => {
                all_layouts(&self.types.body.layouts, type_args.iter().copied())
            }
        }
    }

    fn matches_abi(
        &self,
        id: AbiId,
        args: &[LayoutId],
        destination: LayoutId,
    ) -> Result<(), VerifyError> {
        let abi = self.abi(id)?;
        if args.len() != abi.args.len() {
            return Err(VerifyError::ArgumentCount {
                expected: abi.args.len(),
                found: args.len(),
            });
        }
        args.iter()
            .zip(&abi.args)
            .try_for_each(|(found, arg)| self.types.expect(arg.layout, *found))?;
        self.types.expect(destination, abi.ret.layout)
    }

    fn unwind(&self, unwind: UnwindAction) -> Result<(), VerifyError> {
        match unwind {
            UnwindAction::Continue | UnwindAction::Unreachable => Ok(()),
            UnwindAction::Cleanup(block) => self.jump(block),
            UnwindAction::Terminate(symbol) => self.types.symbol(symbol),
        }
    }
}
