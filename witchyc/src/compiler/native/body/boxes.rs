use super::{Body, I64, InstBuilder, Result, TRAP, Value};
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
        let element = self.buffer_element(id)?;
        match op {
            FreshPosition => unreachable!("handled before reading the element layout"),
            New | AllocateOwned => {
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
            Address | Weaken | Lend | LendMut | BorrowOwned | BorrowOwnedMut => Ok(vec![self.handle(&args[0])?]),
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
            FromLoan | WeakBits => Ok(vec![self.one(&args[0])?]),
            FromBuffer => {
                if self.is_direct(id)? { return Ok(vec![self.handle(&args[0])?]); }
                let handle = self.handle(&args[0])?;
                let kind = self.constant(u64::from(id) + 1);
                Ok(vec![self.runtime_value(Runtime::BufferPointer, &[handle, kind])?])
            }
            EndNull => {
                let handle = self.one(&args[0])?;
                self.fb.ins().trapnz(handle, TRAP);
                Ok(vec![])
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
                let weak = self.one(&args[2])?;
                Ok(vec![weak])
            }
            Ref | Mut | Take => {
                let handle = if op == Take { self.one(&args[0])? } else { self.handle(&args[0])? };
                let is_null = self.fb.ins().icmp_imm_s(super::IntCC::Equal, handle, 0);
                let failed = self.fb.ins().uextend(I64, is_null);
                self.result(result, failed, |b| {
                    if op == Take { b.move_out_of_box(handle, element) } else { Ok(vec![handle]) }
                }, |_| Ok(vec![]))
            }
        }
    }

    fn move_out_of_box(&mut self, address: Value, element: Ty) -> Result<Vec<Value>> {
        let payload = self.load_typed(address, element)?;
        let bytes = self.constant(u64::from(self.layout.storage(element)?.size));
        self.runtime(Runtime::ReleaseBytes, &[address, bytes])?;
        Ok(payload)
    }
}
