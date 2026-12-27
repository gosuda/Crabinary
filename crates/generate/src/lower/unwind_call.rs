//! Cranelift `try_call`, `try_call_indirect`, `catch_unwind` and `Resume` lowering (D18).

use cranelift_codegen::ir::{
    AbiParam, Block, BlockArg, ExceptionTable, ExceptionTableData, ExceptionTableItem,
    ExceptionTag, FuncRef, InstBuilder, SigRef, Signature, Type, Value, types,
};
use instance::abi::{AbiRecord, AbiRecords};
use instance::body::Code;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use receipt::capability::capability_for_generate_construct;

use super::terminator::CallSite;
use super::{Lowered, Lowerer, place, scalar_type, unsupported};
use crate::abi::CallSignature;

/// Checks whether a function participates in unwinding and refuses unsupported targets.
pub(super) fn check_function_unwind(
    outer: &AbiRecord,
    code: &Code,
    abis: &AbiRecords,
    supports_unwind: bool,
) -> Lowered<bool> {
    let mut participates = outer.can_unwind;
    for block in &code.blocks {
        if block_participates(&block.terminator.kind, abis)? {
            participates = true;
        }
    }
    if participates && !supports_unwind {
        return Err(capability_for_generate_construct("unwind"));
    }
    Ok(participates)
}

fn block_participates(kind: &TerminatorKind, abis: &AbiRecords) -> Lowered<bool> {
    match kind {
        TerminatorKind::Resume => Ok(true),
        TerminatorKind::Call { callee, unwind, .. } => {
            let callee_unwinds = callee_can_unwind(callee, abis)?;
            Ok(callee_unwinds || *unwind != UnwindAction::Unreachable)
        }
        _ => Ok(false),
    }
}

fn callee_can_unwind(callee: &Callee, abis: &AbiRecords) -> Lowered<bool> {
    match callee {
        Callee::Direct { abi, .. } | Callee::Indirect { abi, .. } => {
            Ok(abis.get(*abi).ok_or_else(unsupported)?.can_unwind)
        }
        Callee::Intrinsic { name, .. } => Ok(name == "catch_unwind"),
    }
}

/// Whether `code` needs a frame slot holding the active `_Unwind_Exception` pointer.
pub(super) fn needs_exc_slot(code: &Code) -> bool {
    code.blocks.iter().any(|block| {
        matches!(
            block.terminator.kind,
            TerminatorKind::Resume
                | TerminatorKind::Call {
                    unwind: UnwindAction::Cleanup(_),
                    ..
                }
        )
    })
}

struct PreparedTryCall {
    normal_block: Block,
    normal_results: Vec<Value>,
    unwind_block: Block,
    table: ExceptionTable,
}

impl Lowerer<'_> {
    pub(super) fn resume_unwind(&mut self) -> Lowered<()> {
        if !self.supports_unwind {
            return Err(capability_for_generate_construct("unwind"));
        }
        let slot = self.exc_ptr_slot.ok_or_else(unsupported)?;
        let addr = self.stack_slot_addr(slot);
        let exc_ptr = self.load_mem(types::I64, addr, 0);
        self.call_unwind_resume(exc_ptr);
        self.trap()
    }

    pub(super) fn emit_catch_unwind_intrinsic(
        &mut self,
        site: &CallSite<'_>,
        unwind: UnwindAction,
    ) -> Lowered<()> {
        if !self.supports_unwind {
            return Err(capability_for_generate_construct("unwind"));
        }
        if matches!(
            unwind,
            UnwindAction::Cleanup(_) | UnwindAction::Terminate(_)
        ) {
            return Err(unsupported());
        }
        let [try_fn_op, data_op, catch_fn_op] = site.args else {
            return Err(unsupported());
        };
        let dest_ty = self.check_catch_unwind_dest(site)?;
        let try_fn = self.typed_operand(try_fn_op, types::I64)?;
        let data = self.typed_operand(data_op, types::I64)?;
        let catch_fn = self.typed_operand(catch_fn_op, types::I64)?;
        let (normal_block, catch_block, table) = self.prepare_catch_unwind_table()?;
        self.builder.ins().try_call_indirect(try_fn, &[data], table);
        self.finish_catch_unwind_blocks(normal_block, catch_block, catch_fn, data, dest_ty, site)
    }

    fn check_catch_unwind_dest(&self, site: &CallSite<'_>) -> Lowered<Type> {
        let dest_id = self.place_layout(site.destination)?;
        let dest_layout = self.layout_of(dest_id)?;
        let Some(dest_ty @ (types::I8 | types::I32)) = scalar_type(dest_layout)? else {
            return Err(unsupported());
        };
        let conv = self.default_call_conv;
        if !conv.supports_exceptions()
            || conv.exception_payload_types(types::I64).first() != Some(&types::I64)
        {
            return Err(unsupported());
        }
        Ok(dest_ty)
    }

    fn prepare_catch_unwind_table(&mut self) -> Lowered<(Block, Block, ExceptionTable)> {
        let mut try_sig = Signature::new(self.default_call_conv);
        try_sig.params.push(AbiParam::new(types::I64));
        let try_sig_ref = self.builder.func.import_signature(try_sig);
        let normal_block = self.builder.create_block();
        let normal_call = self.builder.func.dfg.block_call(normal_block, &[]);
        let catch_block = self.builder.create_block();
        self.builder.append_block_param(catch_block, types::I64);
        let tag = ExceptionTag::with_number(1).ok_or_else(unsupported)?;
        let catch_call = self
            .builder
            .func
            .dfg
            .block_call(catch_block, &[BlockArg::TryCallExn(0)]);
        let table = self
            .builder
            .func
            .dfg
            .exception_tables
            .push(ExceptionTableData::new(
                try_sig_ref,
                normal_call,
                [ExceptionTableItem::Tag(tag, catch_call)],
            ));
        Ok((normal_block, catch_block, table))
    }

    fn finish_catch_unwind_blocks(
        &mut self,
        normal_block: Block,
        catch_block: Block,
        catch_fn: Value,
        data: Value,
        dest_ty: Type,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        self.builder.switch_to_block(catch_block);
        let exn_ptr = *self
            .builder
            .block_params(catch_block)
            .first()
            .ok_or_else(unsupported)?;
        let mut catch_sig = Signature::new(self.default_call_conv);
        catch_sig.params.push(AbiParam::new(types::I64));
        catch_sig.params.push(AbiParam::new(types::I64));
        let catch_sig_ref = self.builder.func.import_signature(catch_sig);
        self.builder
            .ins()
            .call_indirect(catch_sig_ref, catch_fn, &[data, exn_ptr]);
        self.store_catch_status(site, dest_ty, 1)?;
        self.builder.switch_to_block(normal_block);
        self.store_catch_status(site, dest_ty, 0)
    }

    fn store_catch_status(
        &mut self,
        site: &CallSite<'_>,
        dest_ty: Type,
        status: i64,
    ) -> Lowered<()> {
        let Some(target) = site.target else {
            return self.trap();
        };
        let val = self.builder.ins().iconst(dest_ty, status);
        place::write_scalar_place(self, site.destination, val)?;
        self.goto(target)
    }

    pub(super) fn emit_try_call(
        &mut self,
        function: FuncRef,
        sig_ref: SigRef,
        signature: &CallSignature,
        values: &[Value],
        site: &CallSite<'_>,
        unwind: UnwindAction,
    ) -> Lowered<()> {
        let prepared = self.prepare_try_call(sig_ref, signature, unwind)?;
        self.builder
            .ins()
            .try_call(function, values, prepared.table);
        self.complete_try_call(&prepared, signature, site, unwind)
    }

    pub(super) fn emit_try_call_indirect(
        &mut self,
        callee_val: Value,
        sig_ref: SigRef,
        signature: &CallSignature,
        values: &[Value],
        site: &CallSite<'_>,
        unwind: UnwindAction,
    ) -> Lowered<()> {
        let prepared = self.prepare_try_call(sig_ref, signature, unwind)?;
        self.builder
            .ins()
            .try_call_indirect(callee_val, values, prepared.table);
        self.complete_try_call(&prepared, signature, site, unwind)
    }

    fn prepare_try_call(
        &mut self,
        sig_ref: SigRef,
        signature: &CallSignature,
        unwind: UnwindAction,
    ) -> Lowered<PreparedTryCall> {
        let conv = signature.signature.call_conv;
        if !conv.supports_exceptions()
            || conv.exception_payload_types(types::I64).first() != Some(&types::I64)
        {
            return Err(unsupported());
        }
        let normal_block = self.builder.create_block();
        let mut normal_results = Vec::with_capacity(signature.signature.returns.len());
        let mut normal_args = Vec::with_capacity(signature.signature.returns.len());
        for (idx, param) in signature.signature.returns.iter().enumerate() {
            let ret_idx = u32::try_from(idx).map_err(|_| unsupported())?;
            normal_results.push(
                self.builder
                    .append_block_param(normal_block, param.value_type),
            );
            normal_args.push(BlockArg::TryCallRet(ret_idx));
        }
        let normal_call = self.builder.func.dfg.block_call(normal_block, &normal_args);
        let unwind_block = self.builder.create_block();
        let item = self.exception_item(unwind_block, unwind)?;
        let table = self
            .builder
            .func
            .dfg
            .exception_tables
            .push(ExceptionTableData::new(sig_ref, normal_call, [item]));
        Ok(PreparedTryCall {
            normal_block,
            normal_results,
            unwind_block,
            table,
        })
    }

    fn exception_item(
        &mut self,
        unwind_block: Block,
        unwind: UnwindAction,
    ) -> Lowered<ExceptionTableItem> {
        match unwind {
            UnwindAction::Cleanup(_) => {
                self.builder.append_block_param(unwind_block, types::I64);
                let call = self
                    .builder
                    .func
                    .dfg
                    .block_call(unwind_block, &[BlockArg::TryCallExn(0)]);
                Ok(ExceptionTableItem::Default(call))
            }
            UnwindAction::Terminate(_) => {
                let tag = ExceptionTag::with_number(0).ok_or_else(unsupported)?;
                let call = self.builder.func.dfg.block_call(unwind_block, &[]);
                Ok(ExceptionTableItem::Tag(tag, call))
            }
            UnwindAction::Continue | UnwindAction::Unreachable => Err(unsupported()),
        }
    }

    fn complete_try_call(
        &mut self,
        prepared: &PreparedTryCall,
        signature: &CallSignature,
        site: &CallSite<'_>,
        unwind: UnwindAction,
    ) -> Lowered<()> {
        self.builder.switch_to_block(prepared.unwind_block);
        match unwind {
            UnwindAction::Cleanup(cleanup_bb) => {
                let exn_ptr = *self
                    .builder
                    .block_params(prepared.unwind_block)
                    .first()
                    .ok_or_else(unsupported)?;
                let slot = self.exc_ptr_slot.ok_or_else(unsupported)?;
                let addr = self.stack_slot_addr(slot);
                self.store_mem(exn_ptr, addr, 0);
                self.goto(cleanup_bb)?;
            }
            UnwindAction::Terminate(abort_sym) => {
                self.abort(abort_sym)?;
            }
            UnwindAction::Continue | UnwindAction::Unreachable => return Err(unsupported()),
        }
        self.builder.switch_to_block(prepared.normal_block);
        self.finish_call_values(&prepared.normal_results, signature, site)
    }
}
