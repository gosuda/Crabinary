//! Calls that can unwind, their landing pads and `catch_unwind`.

use cranelift_codegen::ir::{
    AbiParam, Block, BlockArg, BlockCall, ExceptionTableData, ExceptionTableItem, ExceptionTag,
    InstBuilder, Signature, Value, types,
};
use cranelift_codegen::isa::CallConv;
use instance::terminator::UnwindAction;

use super::call::{CallTerm, Target};
use super::memory::Val;
use super::{Lowered, Lowerer, construct};

/// The exception tag of a cleanup pad.
const CLEANUP_TAG: u32 = 0;
/// The exception tag of a pad that stops the unwind.
pub(crate) const CATCH_TAG: u32 = 1;

impl Lowerer<'_> {
    /// Calls through `try_call`; `Continue` has no pad, so the unwind passes.
    pub(super) fn invoke(
        &mut self,
        target: Target,
        args: &[Value],
        unwind: UnwindAction,
    ) -> Lowered<Vec<Value>> {
        let pad = match unwind {
            UnwindAction::Continue | UnwindAction::Unreachable => None,
            UnwindAction::Cleanup(_) | UnwindAction::Terminate(_) => {
                Some(self.builder.create_block())
            }
        };
        let normal = self.try_call(target, args, pad.map(|block| (CLEANUP_TAG, block)));
        if let Some(block) = pad {
            self.fill_pad(block, unwind)?;
        }
        self.builder.switch_to_block(normal);
        Ok(self.builder.block_params(normal).to_vec())
    }

    fn signature_ref(&self, target: Target) -> cranelift_codegen::ir::SigRef {
        match target {
            Target::Direct(function) => self.builder.func.dfg.ext_funcs[function].signature,
            Target::Indirect(signature, _) => signature,
        }
    }

    /// Emits the `try_call` and returns its normal-return block, whose
    /// parameters are the results.
    fn try_call(&mut self, target: Target, args: &[Value], handler: Option<(u32, Block)>) -> Block {
        let signature = self.signature_ref(target);
        let returns: Vec<_> = self.builder.func.dfg.signatures[signature]
            .returns
            .iter()
            .map(|param| param.value_type)
            .collect();
        let normal = self.builder.create_block();
        for ty in &returns {
            self.builder.append_block_param(normal, *ty);
        }
        let pool = &mut self.builder.func.dfg.value_lists;
        let results = (0..).map(BlockArg::TryCallRet).take(returns.len());
        let normal_call = BlockCall::new(normal, results, pool);
        let items = handler.map(|(tag, block)| {
            let call = BlockCall::new(block, [BlockArg::TryCallExn(0)], pool);
            ExceptionTableItem::Tag(ExceptionTag::from_u32(tag), call)
        });
        let table = ExceptionTableData::new(signature, normal_call, items);
        let table = self.builder.func.dfg.exception_tables.push(table);
        match target {
            Target::Direct(function) => self.builder.ins().try_call(function, args, table),
            Target::Indirect(_, pointer) => {
                self.builder.ins().try_call_indirect(pointer, args, table)
            }
        };
        normal
    }

    fn fill_pad(&mut self, block: Block, unwind: UnwindAction) -> Lowered<()> {
        self.builder.switch_to_block(block);
        let exception = self.builder.append_block_param(block, types::I64);
        match unwind {
            UnwindAction::Cleanup(target) => {
                self.builder.def_var(self.exception, exception);
                self.goto(target)
            }
            UnwindAction::Terminate(symbol) => self.abort(symbol),
            UnwindAction::Continue | UnwindAction::Unreachable => Err(construct("unwind")),
        }
    }

    /// `catch_unwind(try_fn, data, catch_fn)`: false when `try_fn` returns,
    /// true after `catch_fn` handled its panic.
    pub(super) fn catch_unwind(&mut self, term: &CallTerm<'_>) -> Lowered<()> {
        let [try_fn, data, catch_fn] = term.args else {
            return Err(construct("unwind"));
        };
        let try_fn = self.value(try_fn)?;
        let data = self.value(data)?;
        let catch_fn = self.value(catch_fn)?;
        let done = self.builder.create_block();
        let caught = self.builder.append_block_param(done, types::I8);
        let pad = self.builder.create_block();
        let pointer = AbiParam::new(types::I64);
        let mut signature = Signature::new(CallConv::SystemV);
        signature.params.push(pointer);
        let try_signature = self.builder.import_signature(signature.clone());
        signature.params.push(pointer);
        let catch_signature = self.builder.import_signature(signature);
        let target = Target::Indirect(try_signature, try_fn);
        let normal = self.try_call(target, &[data], Some((CATCH_TAG, pad)));
        self.builder.switch_to_block(normal);
        self.jump_with(done, 0);
        self.builder.switch_to_block(pad);
        let exception = self.builder.append_block_param(pad, types::I64);
        self.builder
            .ins()
            .call_indirect(catch_signature, catch_fn, &[data, exception]);
        self.jump_with(done, 1);
        self.builder.switch_to_block(done);
        self.finish_intrinsic(term, Val::Scalar(caught))
    }

    fn jump_with(&mut self, block: Block, flag: u64) {
        let flag = self.iconst(types::I8, flag);
        self.builder.ins().jump(block, &[BlockArg::Value(flag)]);
    }
}
