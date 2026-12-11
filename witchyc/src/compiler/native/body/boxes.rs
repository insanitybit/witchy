use super::{Body, InstBuilder, Result, Value, error};
use super::storage::Runtime;
use crate::compiler::{logical_body::{Expr, Ty}, operations::BoxOp};

impl Body<'_, '_> {
    pub(super) fn box_operation(
        &mut self, result: Ty, op: BoxOp, id: u32, args: &[Expr],
    ) -> Result<Vec<Value>> {
        use BoxOp::*;
        if op == FreshPosition {
            let grant = self.handle(&args[0])?;
            return Ok(vec![self.runtime_value(Runtime::FreshPosition, &[grant])?]);
        }
        if op == PauseToken {
            // A pause's token names no storage element.
            let given = self.one(&args[0])?;
            let class = self.fb.ins().ushr_imm_s(given, 60);
            let forged = self.fb.ins().icmp_imm_s(super::IntCC::Equal, class, 3);
            let bit = self.fb.ins().uextend(super::I64, forged);
            let bit = self.fb.ins().ishl_imm_s(bit, 60);
            return Ok(vec![self.fb.ins().isub(given, bit)]);
        }
        if op.token() {
            return Err(error("permission tokens are lowered for the Wasm target only: build for Wasm"));
        }
        let element = self.buffer_element(id)?;
        match op {
            FreshPosition => unreachable!("handled before reading the element layout"),
            AllocateOwned => {
                let grant = self.handle(&args[0])?;
                let payload = self.abi_lanes(&args[1])?;
                let layout = self.layout.storage(element)?;
                let bytes = self.constant(u64::from(layout.size));
                let align = self.constant(u64::from(layout.align));
                let address = self.runtime_value(Runtime::AllocateBytes, &[grant, bytes, align])?;
                let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, address, 0);
                self.result(result, failed, |b| {
                    b.store_typed(address, element, &payload)?;
                    Ok(vec![address])
                }, |_| Ok(payload.clone()))
            }
            FromBox | BorrowOwned | BorrowOwnedMut => Ok(vec![self.handle(&args[0])?]),
            IntoInner => {
                let address = self.one(&args[0])?;
                self.move_out_of_box(address, element)
            }
            WrappingAdd => {
                let base = self.one(&args[0])?;
                let index = self.one(&args[1])?;
                let stride = self.layout.storage(element)?.size;
                Ok(vec![self.offset(base, index, stride)])
            }
            FromLoan | PointerAddress | IntoWord | FromWord => Ok(vec![self.one(&args[0])?]),
            AskToken => {
                let given = self.one(&args[0])?;
                Ok(vec![self.fb.ins().iadd_imm_s(given, crate::compiler::operations::SCHEDULER_TOKENS as i64)])
            }
            PauseToken => unreachable!("handled before reading the element layout"),
            FromAllocation => {
                if !self.is_direct(id)? {
                    return Err(error(super::storage::ALLOCATION_REQUIRED));
                }
                Ok(vec![self.handle(&args[0])?])
            }
            Follow | FollowMut => {
                // The kernel established allocation identity and address equality.
                // Evaluate the loan before the pointer, preserving source evaluation order.
                self.one(&args[0])?;
                Ok(vec![self.one(&args[1])?])
            }
            FollowLoan | FollowLoanMut => {
                self.one(&args[0])?;
                Ok(vec![self.one(&args[1])?])
            }
            Enclosing => {
                let pointer = self.one(&args[2])?;
                Ok(vec![pointer])
            }
            IntoParts | FromParts | Release | Split | Join | Cell | Unsplit | TokenInit | TokenTake | TokenBorrow | TokenBorrowMut =>
                unreachable!("refused above"),
        }
    }

    fn move_out_of_box(&mut self, address: Value, element: Ty) -> Result<Vec<Value>> {
        let payload = self.load_typed(address, element)?;
        let bytes = self.constant(u64::from(self.layout.storage(element)?.size));
        self.runtime(Runtime::ReleaseBytes, &[address, bytes])?;
        Ok(payload)
    }
}
