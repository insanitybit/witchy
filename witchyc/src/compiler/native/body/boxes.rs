use super::{Body, InstBuilder, Result, Value};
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
            FromLoan | PointerAddress => Ok(vec![self.one(&args[0])?]),
            FromBuffer => {
                if self.is_direct(id)? { return Ok(vec![self.handle(&args[0])?]); }
                let handle = self.handle(&args[0])?;
                let kind = self.constant(u64::from(id) + 1);
                Ok(vec![self.runtime_value(Runtime::BufferPointer, &[handle, kind])?])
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
        }
    }

    fn move_out_of_box(&mut self, address: Value, element: Ty) -> Result<Vec<Value>> {
        let payload = self.load_typed(address, element)?;
        let bytes = self.constant(u64::from(self.layout.storage(element)?.size));
        self.runtime(Runtime::ReleaseBytes, &[address, bytes])?;
        Ok(payload)
    }
}
