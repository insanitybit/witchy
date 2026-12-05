//! Cell accesses on legacy buffers. The slot table establishes liveness, and the
//! occupancy bitmap supports dynamic queries and accounts for stored owners.
use super::{Body, I64, IntCC, InstBuilder, MemFlagsData, Result, TRAP, Ty, Value};
use cranelift_codegen::ir::types::{I8, I32};

/// The runtime's `Buffer` header (`#[repr(C)]`): capacity, stride, bytes, occupied (u32),
/// prefix (u32), kind; the payload follows it, and a sparse buffer's bitmap follows the payload.
const CAPACITY: i32 = 0;
const STRIDE: i32 = 8;
const OCCUPIED: i32 = 24;
const PREFIX: i32 = 28;
const KIND: i32 = 32;
const HEADER: i64 = 40;
/// A slot of the runtime's table (`#[repr(C)] Slot`): the buffer at 0, its generation at 8.
const SLOT_BYTES: i64 = 16;
const SLOT_GENERATION: i32 = 8;
/// `Heap::slots`'s length in runtime/native/heap.rs.
const SLOTS: i64 = 1 << 18;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Initialize,
    Take,
    /// A read as `Buffer::range` makes it: one that reaches the prefix moves the prefix on.
    Read,
    /// A read as `witchy_cell` makes it: nothing changes.
    Peek,
}

/// Whether proved cell accesses are written in (the default) or left as runtime calls.
pub(super) fn inline() -> bool {
    !super::super::checked() && std::env::var_os("WITCHY_NATIVE_RUNTIME_CELLS").is_none()
}

/// Instrument direct allocation accesses with independent runtime bounds and initialization state.
pub(super) fn observed() -> bool {
    std::env::var_os("WITCHY_NATIVE_OBSERVED").is_some()
}

impl Body<'_, '_> {
    /// The buffer header a handle names, as the runtime's `live` finds it.
    fn live_inline(&mut self, handle: Value) -> Result<Value> {
        let flags = MemFlagsData::new();
        let id = self.fb.ins().band_imm_u(handle, 0xffff_ffff);
        let index = self.fb.ins().iadd_imm_s(id, -1);
        let outside = self.fb.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, index, SLOTS);
        self.fb.ins().trapnz(outside, TRAP);
        let table = self.fb.ins().symbol_value(I64, self.heap);
        let offset = self.fb.ins().imul_imm_u(index, SLOT_BYTES);
        let slot = self.fb.ins().iadd(table, offset);
        let generation = self.fb.ins().uload32(flags, slot, SLOT_GENERATION);
        let wanted = self.fb.ins().ushr_imm_u(handle, 32);
        let stale = self.fb.ins().icmp(IntCC::NotEqual, generation, wanted);
        self.fb.ins().trapnz(stale, TRAP);
        let buffer = self.fb.ins().load(I64, flags, slot, 0);
        // A released slot keeps its generation and holds no buffer.
        self.fb.ins().trapz(buffer, TRAP);
        Ok(buffer)
    }

    /// Apply the proved transition to a buffer and return its element address.
    pub(super) fn proved_cells(&mut self, handle: Value, element: Ty, index: Value, count: Value, change: Change) -> Result<Value> {
        // A size is 32 bits wide, so it is the same number signed.
        let stride = self.buffer_stride(element)? as i64;
        let flags = MemFlagsData::new();
        // Nothing read before may be taken from a cache across a store to the heap.
        self.reads.clear();
        let buffer = self.live_inline(handle)?;
        let prefix = self.fb.ins().uload32(flags, buffer, PREFIX);
        let end = self.fb.ins().iadd(index, count);

        // Sparse: one bit a cell after the payload, the count of full cells, and a prefix
        // that is a lower bound of the leading full cells.
        match change {
            Change::Peek => {}
            Change::Read => {
                // As `Buffer::range`: a read that reaches the prefix shows the cells it read full.
                let from_below = self.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, index, prefix);
                let past = self.fb.ins().icmp(IntCC::UnsignedGreaterThan, end, prefix);
                let both = self.fb.ins().band(from_below, past);
                let next = self.fb.ins().select(both, end, prefix);
                let next = self.fb.ins().ireduce(I32, next);
                self.fb.ins().store(flags, next, buffer, PREFIX);
            }
            Change::Initialize | Change::Take => {
                let capacity = self.fb.ins().load(I64, flags, buffer, CAPACITY);
                let payload_bytes = self.fb.ins().imul_imm_u(capacity, stride);
                let bitmap = self.fb.ins().iadd_imm_s(buffer, HEADER);
                let bitmap = self.fb.ins().iadd(bitmap, payload_bytes);
                let byte_index = self.fb.ins().ushr_imm_u(index, 3);
                let byte_address = self.fb.ins().iadd(bitmap, byte_index);
                let byte = self.fb.ins().uload8(I64, flags, byte_address, 0);
                let bit = self.fb.ins().band_imm_u(index, 7);
                let one = self.fb.ins().iconst(I64, 1);
                let mask = self.fb.ins().ishl(one, bit);
                let occupied = self.fb.ins().uload32(flags, buffer, OCCUPIED);
                let (byte, occupied, next) = if change == Change::Initialize {
                    let byte = self.fb.ins().bor(byte, mask);
                    let occupied = self.fb.ins().iadd_imm_s(occupied, 1);
                    // As `heap_range::mark`: the prefix moves only when this cell is at it.
                    let at = self.fb.ins().icmp(IntCC::Equal, index, prefix);
                    (byte, occupied, self.fb.ins().select(at, end, prefix))
                } else {
                    let keep = self.fb.ins().bnot(mask);
                    let byte = self.fb.ins().band(byte, keep);
                    let occupied = self.fb.ins().iadd_imm_s(occupied, -1);
                    (byte, occupied, self.fb.ins().umin(prefix, index))
                };
                let byte = self.fb.ins().ireduce(I8, byte);
                self.fb.ins().store(flags, byte, byte_address, 0);
                let occupied = self.fb.ins().ireduce(I32, occupied);
                self.fb.ins().store(flags, occupied, buffer, OCCUPIED);
                let next = self.fb.ins().ireduce(I32, next);
                self.fb.ins().store(flags, next, buffer, PREFIX);
            }
        }
        let offset = self.fb.ins().imul_imm_u(index, stride);
        let payload = self.fb.ins().iadd_imm_s(buffer, HEADER);
        let address = self.fb.ins().iadd(payload, offset);
        Ok(address)
    }

    /// A checked cell access, as `witchy_cell` makes it, without the call: the element type
    /// (a mismatch traps), then status 1 for an index past the capacity and 2 for a cell in the
    /// wrong state, else 0 with the cell marked. The address is the cell's when the status is 0.
    pub(super) fn checked_cell(&mut self, handle: Value, type_id: Value, index: Value, change: Change) -> Result<(Value, Value)> {
        let flags = MemFlagsData::new();
        self.reads.clear();
        let buffer = self.live_inline(handle)?;
        let kind = self.fb.ins().load(I64, flags, buffer, KIND);
        let other = self.fb.ins().icmp(IntCC::NotEqual, kind, type_id);
        self.fb.ins().trapnz(other, TRAP);
        let capacity = self.fb.ins().load(I64, flags, buffer, CAPACITY);
        let stride = self.fb.ins().load(I64, flags, buffer, STRIDE);

        let inside = self.fb.create_block();
        let allowed = self.fb.create_block();
        let done = self.fb.create_block();
        self.fb.append_block_param(done, I64);
        let past = self.fb.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, index, capacity);
        let one = self.fb.ins().iconst(I64, 1);
        self.fb.ins().brif(past, done, &[one.into()], inside, &[]);

        // `Buffer::permits` for one cell.
        self.fb.switch_to_block(inside);
        self.fb.seal_block(inside);
        let prefix = self.fb.ins().uload32(flags, buffer, PREFIX);
        let payload_bytes = self.fb.ins().imul(capacity, stride);
        let bitmap = self.fb.ins().iadd_imm_s(buffer, HEADER);
        let bitmap = self.fb.ins().iadd(bitmap, payload_bytes);
        let byte_index = self.fb.ins().ushr_imm_u(index, 3);
        let byte_address = self.fb.ins().iadd(bitmap, byte_index);
        let byte = self.fb.ins().uload8(I64, flags, byte_address, 0);
        let bit = self.fb.ins().band_imm_u(index, 7);
        let shifted = self.fb.ins().ushr(byte, bit);
        let full = self.fb.ins().band_imm_u(shifted, 1);
        let sparse_ok = match change {
            Change::Initialize => self.fb.ins().icmp_imm_u(IntCC::Equal, full, 0),
            _ => {
                let below = self.fb.ins().icmp(IntCC::UnsignedLessThan, index, prefix);
                let set = self.fb.ins().icmp_imm_u(IntCC::NotEqual, full, 0);
                self.fb.ins().bor(below, set)
            }
        };
        let two = self.fb.ins().iconst(I64, 2);
        self.fb.ins().brif(sparse_ok, allowed, &[], done, &[two.into()]);

        // Allowed: marked as `Buffer::mark` marks it (a read changes nothing).
        self.fb.switch_to_block(allowed);
        self.fb.seal_block(allowed);
        if change != Change::Peek && change != Change::Read {
            self.mark_one(buffer, index, change)?;
        }
        let zero = self.fb.ins().iconst(I64, 0);
        self.fb.ins().jump(done, &[zero.into()]);

        self.fb.switch_to_block(done);
        self.fb.seal_block(done);
        let status = self.fb.block_params(done)[0];
        let offset = self.fb.ins().imul(index, stride);
        let payload = self.fb.ins().iadd_imm_s(buffer, HEADER);
        Ok((status, self.fb.ins().iadd(payload, offset)))
    }

    /// Mark one allowed cell initialized or taken, as `heap_range::mark` does.
    fn mark_one(&mut self, buffer: Value, index: Value, change: Change) -> Result<()> {
        let flags = MemFlagsData::new();
        let prefix = self.fb.ins().uload32(flags, buffer, PREFIX);
        let end = self.fb.ins().iadd_imm_s(index, 1);
        let capacity = self.fb.ins().load(I64, flags, buffer, CAPACITY);
        let stride = self.fb.ins().load(I64, flags, buffer, STRIDE);
        let payload_bytes = self.fb.ins().imul(capacity, stride);
        let bitmap = self.fb.ins().iadd_imm_s(buffer, HEADER);
        let bitmap = self.fb.ins().iadd(bitmap, payload_bytes);
        let byte_index = self.fb.ins().ushr_imm_u(index, 3);
        let byte_address = self.fb.ins().iadd(bitmap, byte_index);
        let byte = self.fb.ins().uload8(I64, flags, byte_address, 0);
        let bit = self.fb.ins().band_imm_u(index, 7);
        let one = self.fb.ins().iconst(I64, 1);
        let mask = self.fb.ins().ishl(one, bit);
        let occupied = self.fb.ins().uload32(flags, buffer, OCCUPIED);
        let (byte, occupied, next) = if change == Change::Initialize {
            let byte = self.fb.ins().bor(byte, mask);
            let occupied = self.fb.ins().iadd_imm_s(occupied, 1);
            let at = self.fb.ins().icmp(IntCC::Equal, index, prefix);
            (byte, occupied, self.fb.ins().select(at, end, prefix))
        } else {
            let keep = self.fb.ins().bnot(mask);
            let byte = self.fb.ins().band(byte, keep);
            let occupied = self.fb.ins().iadd_imm_s(occupied, -1);
            (byte, occupied, self.fb.ins().umin(prefix, index))
        };
        let byte = self.fb.ins().ireduce(I8, byte);
        self.fb.ins().store(flags, byte, byte_address, 0);
        let occupied = self.fb.ins().ireduce(I32, occupied);
        self.fb.ins().store(flags, occupied, buffer, OCCUPIED);
        let next = self.fb.ins().ireduce(I32, next);
        self.fb.ins().store(flags, next, buffer, PREFIX);
        Ok(())
    }
}
