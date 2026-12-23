use super::{Body, InstBuilder, Result, Value, error};
use super::storage::{Access, Runtime};
use crate::compiler::{logical_body::{Expr, Ty}, operations::BoxOp};

impl Body<'_, '_> {
    pub(super) fn box_operation(
        &mut self, result: Ty, op: BoxOp, id: u32, args: &[Expr],
    ) -> Result<Vec<Value>> {
        use BoxOp::*;
        if op == FreshPosition {
            let grant = self.allocator_grant(&args[0])?;
            return Ok(vec![self.runtime_value(Runtime::FreshPosition, &[grant])?]);
        }
        if op == PauseToken {
            // A pause's token names no storage element.
            let given = self.one(&args[0])?;
            let class = self.fb.ins().ushr_imm_s(given, 60);
            let forged = self.fb.ins().icmp_imm_s(super::IntCC::Equal, class, 3);
            let bit = self.fb.ins().uextend(super::I64, forged);
            let bit = self.fb.ins().ishl_imm_s(bit, 60);
            let kept = self.fb.ins().isub(given, bit);
            // A waiter's entry, alone or after ALSO: bit 58 goes.
            let high = self.fb.ins().ushr_imm_s(kept, 58);
            let class = self.fb.ins().band_imm_s(high, 55);
            let forged = self.fb.ins().icmp_imm_s(super::IntCC::Equal, class, 1);
            let bit = self.fb.ins().uextend(super::I64, forged);
            let bit = self.fb.ins().ishl_imm_s(bit, 58);
            return Ok(vec![self.fb.ins().isub(kept, bit)]);
        }
        if op.token() {
            return self.token_operation(op, id, args);
        }
        let element = self.buffer_element(id)?;
        match op {
            // `Cell<T>`'s value through a shared reference to the cell, whose one field is at
            // offset 0. A write clears the reads kept of shared parameters.
            CellGet => {
                let address = self.one(&args[0])?;
                self.load_typed(address, element)
            }
            CellSet => {
                let address = self.one(&args[0])?;
                let payload = self.abi_lanes(&args[1])?;
                self.reads.clear();
                self.store_typed(address, element, &payload)?;
                Ok(Vec::new())
            }
            // Both operands are ready before the old value is read: making the new one may
            // itself change the cell.
            CellReplace => {
                let address = self.one(&args[0])?;
                let payload = self.abi_lanes(&args[1])?;
                self.reads.clear();
                let held = self.load_typed(address, element)?;
                self.store_typed(address, element, &payload)?;
                Ok(held)
            }
            // Another handle: one more in the count, and the same address.
            CountedShare => {
                let address = self.handle(&args[0])?;
                self.count_handles(address, element, 1)?;
                Ok(vec![address])
            }
            // The last handle gets the box; for any other the address goes no further.
            CountedEnd => {
                let address = self.one(&args[0])?;
                let left = self.count_handles(address, element, -1)?;
                let others = self.fb.ins().icmp_imm_s(super::IntCC::NotEqual, left, 0);
                self.result(result, others, |_| Ok(vec![address]), |_| Ok(Vec::new()))
            }
            FreshPosition => unreachable!("handled before reading the element layout"),
            TryGrow => {
                let grant = self.allocator_grant(&args[0])?;
                let old = self.one(&args[1])?;
                let capacity = self.one(&args[2])?;
                let length = self.one(&args[3])?;
                let requested = self.one(&args[4])?;
                let layout = self.layout.storage(element)?;
                let stride = self.constant(u64::from(layout.size));
                let align = self.constant(u64::from(layout.align));
                let grow = if self.check_allocations { Runtime::CheckedGrowArray } else { Runtime::GrowArray };
                let new = self.runtime_value(grow, &[grant, old, capacity, length, requested, stride, align])?;
                let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, new, 0);
                self.result(result, failed, |_| Ok(vec![new]), |_| Ok(vec![old]))
            }
            AllocateOwned => {
                let grant = self.allocator_grant(&args[0])?;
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
            // The work runs only once the box is there, and what it makes goes straight in.
            AllocateWith => {
                let grant = self.allocator_grant(&args[0])?;
                let layout = self.layout.storage(element)?;
                let bytes = self.constant(u64::from(layout.size));
                let align = self.constant(u64::from(layout.align));
                let address = self.runtime_value(Runtime::AllocateBytes, &[grant, bytes, align])?;
                let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, address, 0);
                self.result(result, failed, |b| {
                    let payload = b.abi_lanes(&args[1])?;
                    b.store_typed(address, element, &payload)?;
                    Ok(vec![address])
                }, |_| Ok(Vec::new()))
            }
            AddressOf => Ok(vec![self.one(&args[0])?]),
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
            // A `GhostCell<G, T>`'s value is at the cell's own address.
            FromLoan | PointerAddress | IntoWord | FromWord | GhostMut => Ok(vec![self.one(&args[0])?]),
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
            IntoParts | FromParts | Release | Split | Join | Cell | Unsplit | TokenInit | TokenTake | TokenBorrow | TokenBorrowMut
            | TokenSlice | TokenSliceMut | PoolNew | PoolAdd | PoolClaim | PoolParts
            | ChunksNew | ChunkPush | ChunkHeader | ChunkClaim | ChunkPop | ChunksEnd => unreachable!("lowered by token_operation"),
        }
    }

    /// A permission token operation (docs/pointer-memory.md, "Permission tokens"). Tokens have
    /// no lanes, and each token operand is a place (check/calls/memory.rs `token_operand`), so
    /// only the run-time operands are evaluated, in source order, as on Wasm (wasm/concrete.rs
    /// `token`). An allocation in token mode is still its base address.
    fn token_operation(&mut self, op: BoxOp, id: u32, args: &[Expr]) -> Result<Vec<Value>> {
        use BoxOp::*;
        let element = self.buffer_element(id)?;
        let stride = self.layout.storage(element)?.size;
        // Checked builds keep each cell's state, as for an owner's cells (heap_checked.rs).
        let cells = |this: &mut Self, pointer: Value, count: Value, access: Access| -> Result<Value> {
            if !this.check_allocations { return Ok(pointer); }
            let found = this.checked_access(pointer, None, count, stride, access)?;
            let different = this.fb.ins().icmp(super::IntCC::NotEqual, pointer, found);
            this.fb.ins().trapnz(different, super::TRAP);
            Ok(pointer)
        };
        let cell = |this: &mut Self, pointer: Value, mode: Access| -> Result<Value> {
            let one = this.constant(1);
            cells(this, pointer, one, mode)
        };
        match op {
            IntoParts | FromParts => Ok(vec![self.one(&args[0])?]),
            Release => {
                let base = self.one(&args[0])?;
                let count = self.one(&args[3])?;
                if self.check_allocations {
                    let stride = self.constant(u64::from(stride));
                    self.runtime(super::storage::Runtime::CheckedReleaseArray, &[base, count, stride])?;
                } else {
                    let bytes = self.fb.ins().imul_imm_s(count, i64::from(stride));
                    self.runtime(super::storage::Runtime::ReleaseBytes, &[base, bytes])?;
                }
                Ok(Vec::new())
            }
            Split | Cell => { self.one(&args[1])?; Ok(Vec::new()) }
            Join | Unsplit | PoolNew | PoolAdd | PoolParts | ChunksNew | ChunkPush | ChunkPop | ChunksEnd => Ok(Vec::new()),
            // The newest header, lent: its address (the chunks operand is erased).
            ChunkHeader => {
                let pointer = self.one(&args[1])?;
                Ok(vec![cell(self, pointer, Access::Shared)?])
            }
            PoolClaim | ChunkClaim => {
                let pointer = self.one(&args[1])?;
                let payload = self.abi_lanes(&args[2])?;
                let pointer = cell(self, pointer, Access::Init)?;
                self.initialize_cell(pointer, element, &payload)?;
                Ok(vec![pointer])
            }
            TokenInit => {
                let pointer = self.one(&args[0])?;
                let payload = self.abi_lanes(&args[2])?;
                let pointer = cell(self, pointer, Access::Init)?;
                self.initialize_cell(pointer, element, &payload)?;
                Ok(Vec::new())
            }
            TokenTake => {
                let pointer = self.one(&args[0])?;
                let pointer = cell(self, pointer, Access::Take)?;
                // Taking a cell requires an exclusive token for this
                // initialized element. Its bytes are accessible here,
                // but the proof licenses neither motion nor reuse
                // across a write. Keep the checked transition above.
                let mut flags = super::MemFlagsData::new();
                if self.loops.token_reads && !self.check_allocations {
                    self.loops.takes = true;
                    flags.set_notrap();
                }
                self.load_cells(pointer, element, flags)
            }
            TokenBorrow | TokenBorrowMut => {
                let pointer = self.one(&args[0])?;
                let access = if op == TokenBorrow { Access::Shared } else { Access::Exclusive };
                Ok(vec![cell(self, pointer, access)?])
            }
            // A slice is the first cell's address and the count.
            TokenSlice | TokenSliceMut => {
                let pointer = self.one(&args[0])?;
                let length = self.one(&args[2])?;
                let access = if op == TokenSlice { Access::Shared } else { Access::Exclusive };
                Ok(vec![cells(self, pointer, length, access)?, length])
            }
            _ => unreachable!("a token operation"),
        }
    }

    fn move_out_of_box(&mut self, address: Value, element: Ty) -> Result<Vec<Value>> {
        let payload = self.load_typed(address, element)?;
        let bytes = self.constant(u64::from(self.layout.storage(element)?.size));
        self.runtime(Runtime::ReleaseBytes, &[address, bytes])?;
        Ok(payload)
    }

    /// Adds `by` to the count a counted record begins with, and gives the new count.
    fn count_handles(&mut self, address: Value, record: Ty, by: i64) -> Result<Value> {
        let at = self.layout.field(record, 0)?.byte_offset;
        self.reads.clear();
        let place = self.fb.ins().iadd_imm_s(address, i64::from(at));
        let count = self.load_word(place);
        let count = self.fb.ins().iadd_imm_s(count, by);
        self.fb.ins().store(super::MemFlagsData::new(), count, place, 0);
        Ok(count)
    }
}
