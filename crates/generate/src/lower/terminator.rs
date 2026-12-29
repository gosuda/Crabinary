//! Block terminators: jumps, switches, returns, unwinding and direct or indirect calls.

mod call_args;
mod calls;
mod thunks;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block, InstBuilder, LibCall, TrapCode, Type, Value};
use instance::mir::{BlockId, LocalId, Operand, Place};
use instance::terminator::{SwitchCase, TerminatorKind};

pub(super) use self::thunks::append_thunks;
use super::value::mask_bits;
use super::{Lowered, Lowerer, cast_abi, memory, place, unsupported};
use crate::abi::{CallSignature, Passing};

/// The parts of one call terminator that do not name the callee.
pub(super) struct CallSite<'a> {
    pub(super) args: &'a [Operand],
    pub(super) destination: &'a Place,
    pub(super) target: Option<BlockId>,
}

pub(super) fn libcall_name(call: LibCall) -> Lowered<&'static str> {
    match call {
        LibCall::Memcpy => Ok("memcpy"),
        LibCall::Memset => Ok("memset"),
        LibCall::Memmove => Ok("memmove"),
        LibCall::Memcmp => Ok("memcmp"),
        LibCall::ElfTlsGetAddr => Ok("__tls_get_addr"),
        LibCall::FmaF32 => Ok("fmaf"),
        LibCall::FmaF64 => Ok("fma"),
        _ => rounding_libcall(call),
    }
}

fn rounding_libcall(call: LibCall) -> Lowered<&'static str> {
    match call {
        LibCall::CeilF32 => Ok("ceilf"),
        LibCall::CeilF64 => Ok("ceil"),
        LibCall::FloorF32 => Ok("floorf"),
        LibCall::FloorF64 => Ok("floor"),
        LibCall::TruncF32 => Ok("truncf"),
        LibCall::TruncF64 => Ok("trunc"),
        LibCall::NearestF32 => Ok("nearbyintf"),
        LibCall::NearestF64 => Ok("nearbyint"),
        _ => Err(unsupported()),
    }
}

impl Lowerer<'_> {
    /// Emits the terminator of the current block.
    pub(super) fn terminator(&mut self, kind: &TerminatorKind) -> Lowered<()> {
        match kind {
            TerminatorKind::Goto(target) => self.goto(*target),
            TerminatorKind::Switch {
                value,
                cases,
                otherwise,
            } => self.switch(value, cases, *otherwise),
            TerminatorKind::Return => self.return_local(),
            TerminatorKind::Unreachable => self.trap(),
            TerminatorKind::Resume => self.resume_unwind(),
            TerminatorKind::Abort(symbol) => self.abort(*symbol),
            TerminatorKind::Call {
                callee,
                args,
                destination,
                target,
                unwind,
            } => {
                let site = CallSite {
                    args,
                    destination,
                    target: *target,
                };
                self.call(callee, *unwind, &site)
            }
        }
    }

    pub(super) fn block_of(&self, id: BlockId) -> Lowered<Block> {
        let index = usize::try_from(id.0).map_err(|_| unsupported())?;
        self.blocks.get(index).copied().ok_or_else(unsupported)
    }

    pub(super) fn goto(&mut self, id: BlockId) -> Lowered<()> {
        let target = self.block_of(id)?;
        self.builder.ins().jump(target, &[]);
        Ok(())
    }

    fn switch(&mut self, value: &Operand, cases: &[SwitchCase], otherwise: BlockId) -> Lowered<()> {
        let tested = self.operand(value)?;
        let ty = self.builder.func.dfg.value_type(tested);
        if !ty.is_int() {
            return Err(unsupported());
        }
        for case in cases {
            let target = self.block_of(case.target)?;
            let expected = self.int_constant(mask_bits(case.value, ty.bytes()), ty)?;
            let hit = self.builder.ins().icmp(IntCC::Equal, tested, expected);
            let next = self.builder.create_block();
            self.builder.ins().brif(hit, target, &[], next, &[]);
            self.builder.switch_to_block(next);
        }
        self.goto(otherwise)
    }

    fn return_local(&mut self) -> Lowered<()> {
        let mut values: Vec<Value> = Vec::new();
        let ret_place = Place {
            local: LocalId(0),
            projection: Vec::new(),
        };
        match self.ret {
            Passing::One(ty) => {
                values.push(self.typed_operand(&Operand::Copy(ret_place.clone()), ty)?);
            }
            Passing::Pair(first_ty, second_ty) => {
                let pair = memory::read_pair_operand(
                    self,
                    &Operand::Copy(ret_place),
                    (first_ty, second_ty),
                )?;
                values.push(pair.0);
                values.push(pair.1);
            }
            Passing::Cast(plan) => {
                let addr = place::expect_memory_place(self, &ret_place)?;
                values.extend(cast_abi::load_piece_values(self, addr, plan)?);
            }
            Passing::Ignore | Passing::Indirect { .. } => {}
            Passing::Promoted { .. } | Passing::StackArgument { .. } => return Err(unsupported()),
        }
        self.builder.ins().return_(&values);
        Ok(())
    }

    pub(super) fn trap(&mut self) -> Lowered<()> {
        let code = TrapCode::user(1).ok_or_else(unsupported)?;
        self.builder.ins().trap(code);
        Ok(())
    }

    fn store_call_return(
        &mut self,
        results: &[Value],
        passing: Passing,
        destination: &Place,
    ) -> Lowered<()> {
        match passing {
            Passing::One(_) => {
                let result = results.first().copied().ok_or_else(unsupported)?;
                place::write_scalar_place(self, destination, result)
            }
            Passing::Pair(first_ty, second_ty) => {
                self.write_pair_values(results, destination, (first_ty, second_ty))
            }
            Passing::Cast(plan) => cast_abi::store_piece_place(self, destination, plan, results),
            Passing::Ignore | Passing::Indirect { .. } => Ok(()),
            Passing::Promoted { .. } | Passing::StackArgument { .. } => Err(unsupported()),
        }
    }

    fn write_pair_values(
        &mut self,
        results: &[Value],
        destination: &Place,
        types: (Type, Type),
    ) -> Lowered<()> {
        let first = results.first().copied().ok_or_else(unsupported)?;
        let second = results.get(1).copied().ok_or_else(unsupported)?;
        memory::write_pair_place(self, destination, (first, second), types)
    }

    pub(super) fn finish_call_values(
        &mut self,
        results: &[Value],
        signature: &CallSignature,
        site: &CallSite<'_>,
    ) -> Lowered<()> {
        let Some(target) = site.target else {
            return self.trap();
        };
        self.store_call_return(results, signature.ret, site.destination)?;
        self.goto(target)
    }
}
