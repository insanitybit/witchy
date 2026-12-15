use super::*;

impl Emitter<'_> {
    /// `count * stride` payload bytes from `from` to `to` in program memory, eight at a time and
    /// then byte by byte. The runs are in distinct allocations, so they do not overlap.
    fn copy_bytes(&mut self, out: &mut Vec<u8>, to: u32, from: u32, count: u32, buffer: u32) {
        let stride = self.layouts.element_layouts()[buffer as usize].stride;
        let bytes = self.temporary(Ty::U64);
        get(out, count); out.push(0x42); signed(out, stride as i64); out.push(0x7e); indexed(out, 0x21, bytes);
        let at = self.temporary(Ty::U64);
        out.extend([0x42, 0]); indexed(out, 0x21, at);
        for (width, load, store, align) in [(8i64, 0x29u8, 0x37u8, 3u8), (1, 0x31, 0x3c, 0)] {
            // while at + width <= bytes: to[at] = from[at]; at += width
            out.extend([0x02, 0x40, 0x03, 0x40]);
            get(out, at); out.push(0x42); signed(out, width); out.push(0x7c); get(out, bytes); out.push(0x56); // > bytes
            out.extend([0x0d, 1]);
            get(out, to); get(out, at); out.extend([0x7c, 0xa7]);
            get(out, from); get(out, at); out.extend([0x7c, 0xa7]);
            out.extend([load, align, 0]);
            out.extend([store, align, 0]);
            get(out, at); out.push(0x42); signed(out, width); out.push(0x7c); indexed(out, 0x21, at);
            out.extend([0x0c, 0, 0x0b, 0x0b]);
        }
    }
    /// Linear memory has no realloc helper. On success move the initialized prefix
    /// and release the old extent. On failure return its untouched owner.
    pub(super) fn grow_array(&mut self, out: &mut Vec<u8>, id: u32, args: &[Expr], result: Ty) {
        let layout = &self.layouts.element_layouts()[id as usize];
        let stride = layout.stride;
        let request = crate::compiler::wasm::allocator::allocation_layout(stride, layout.alignment);
        self.expr(out, &args[0]);
        Self::memory(out, Ty::Allocator, false);
        let old = self.capture(out, &args[1]);
        let capacity = self.capture(out, &args[2]);
        let length = self.capture(out, &args[3]);
        out.push(0x42); signed(out, request as i64);
        self.expr(out, &args[4]);
        call(out, self.indices.try_alloc);
        out.push(0x1a); // discard the allocator's error code
        let output = self.result_locals(out, result);
        indexed(out, 0x21, output + 1); // new base, zero on failure
        self.tag_word(output);
        indexed(out, 0x22, output);
        out.extend([0x04, 0x40]); // if allocation failed
        get(out, old); indexed(out, 0x21, output + 2);
        out.push(0x05);
        self.copy_bytes(out, output + 1, old, length, id);
        get(out, old); get(out, capacity);
        out.push(0x42); signed(out, stride as i64); out.push(0x7e);
        call(out, self.indices.release);
        out.push(0x0b);
        for slot in output..output + 3 { get(out, slot); }
    }

    pub(super) fn proved_cell(&mut self, out: &mut Vec<u8>, base: u32, index: u32, buffer: u32) -> u32 {
        let descriptor = &self.layouts.element_layouts()[buffer as usize];
        let stride = descriptor.stride;
        get(out, base);
        get(out, index); out.push(0x42); signed(out, stride as i64); out.extend([0x7e, 0x7c]);
        let address = self.temporary(Ty::U64);
        indexed(out, 0x21, address);
        address
    }
    pub(super) fn storage(&mut self, out: &mut Vec<u8>, op: StorageOp, receiver: &Expr,
        index: &Expr, value: Option<&Expr>, buffer: u32) {
        let element = self.layouts.element_layouts()[buffer as usize].element;
        let descriptor = &self.layouts.element_layouts()[buffer as usize];
        let stride = descriptor.stride;
        let word = Ty::Allocation(buffer);
        self.expr(out, receiver);
        if op == StorageOp::DiscardRangeUnchecked {
            out.push(0x1a);
            self.expr(out, index); out.push(0x1a);
            self.expr(out, value.expect("discard range end")); out.push(0x1a);
            return;
        }
        if op == StorageOp::ReleaseAllocation {
            self.expr(out, index);
            out.push(0x42); signed(out, stride as i64); out.push(0x7e);
            call(out, self.indices.release);
            return;
        }
        Self::memory(out, word, false); // permission load, never owner Copy
        let base = self.temporary(Ty::U64); indexed(out, 0x21, base);
        let index = self.capture(out, index); // exactly once, after the receiver
        // Evaluate a stored value after the receiver and index.
        let early = matches!(op, StorageOp::InitUnchecked | StorageOp::ReplaceUnchecked | StorageOp::FillUnchecked);
        let incoming = if early { value.map(|value| self.capture(out, value)) } else { None };
        let cells = self.layouts.cells(element).expect("checked element cells");
        let guards = self.layouts.guards(element);
        // The current proof establishes bounds and which payloads are initialized.
        match op {
            StorageOp::InitUnchecked => {
                let address = self.proved_cell(out, base, index, buffer);
                let incoming = incoming.expect("typed unchecked init payload");
                Self::store_cells(out, &cells, &guards, address, incoming);
                return;
            }
            StorageOp::ReplaceUnchecked => {
                let address = self.proved_cell(out, base, index, buffer);
                Self::load_cells(out, &cells, &guards, address, None);
                Self::store_cells(out, &cells, &guards, address, incoming.expect("typed replacement payload"));
                return;
            }
            StorageOp::TakeUnchecked | StorageOp::GetUnchecked => {
                let address = self.proved_cell(out, base, index, buffer);
                Self::load_cells(out, &cells, &guards, address, None);
                return;
            }
            StorageOp::MovePrefixUnchecked => {
                // `index` is the count; the target is evaluated after it. Both are places, read
                // without running anything, so the order cannot be seen.
                let target = value.expect("a range move's target");
                self.expr(out, target);
                Self::memory(out, word, false);
                let target_base = self.temporary(Ty::U64); indexed(out, 0x21, target_base);
                let zero = self.temporary(Ty::U64); out.extend([0x42, 0]); indexed(out, 0x21, zero);
                let to = self.proved_cell(out, target_base, zero, buffer);
                let from = self.proved_cell(out, base, zero, buffer);
                self.copy_bytes(out, to, from, index, buffer);
                return;
            }
            StorageOp::TakePrefixUnchecked => return,
            StorageOp::ReadWordUnchecked => {
                let count = self.capture(out, value.expect("a word read's count"));
                let at = self.proved_cell(out, base, index, buffer);
                get(out, count); out.extend([0x42, 8, 0x51]); // i64.eq
                out.extend([0x04, 0x7e]); // if (result i64)
                get(out, at); out.push(0xa7); out.extend([0x29, 0, 0]); // i64.load, byte aligned
                out.push(0x05);
                let word = self.temporary(Ty::U64);
                let k = self.temporary(Ty::U64);
                out.extend([0x42, 0]); indexed(out, 0x21, word);
                out.extend([0x42, 0]); indexed(out, 0x21, k);
                out.extend([0x02, 0x40, 0x03, 0x40]);
                get(out, k); get(out, count); out.extend([0x5a, 0x0d, 1]); // k >= count: out
                get(out, word);
                get(out, at); get(out, k); out.extend([0x7c, 0xa7]); out.extend([0x31, 0, 0]); // i64.load8_u
                get(out, k); out.extend([0x42, 3, 0x86, 0x86]); // << (k * 8)
                out.push(0x84); indexed(out, 0x21, word); // i64.or
                get(out, k); out.extend([0x42, 1, 0x7c]); indexed(out, 0x21, k);
                out.extend([0x0c, 0, 0x0b, 0x0b]);
                get(out, word);
                out.push(0x0b);
                return;
            }
            StorageOp::InitWordUnchecked => {
                let Some(Expr { kind: Value::Aggregate(parts), .. }) = value else { unreachable!("checked: (word, count)") };
                let [word, count] = parts.as_slice() else { unreachable!("checked: (word, count)") };
                let word = self.capture(out, word);
                let count = self.capture(out, count);
                let at = self.proved_cell(out, base, index, buffer);
                get(out, count); out.extend([0x42, 8, 0x51]); // i64.eq
                out.extend([0x04, 0x40]);
                get(out, at); out.push(0xa7); get(out, word); out.extend([0x37, 0, 0]); // i64.store, byte aligned
                out.push(0x05);
                let k = self.temporary(Ty::U64);
                out.extend([0x42, 0]); indexed(out, 0x21, k);
                out.extend([0x02, 0x40, 0x03, 0x40]);
                get(out, k); get(out, count); out.extend([0x5a, 0x0d, 1]); // k >= count: out
                get(out, at); get(out, k); out.extend([0x7c, 0xa7]);
                get(out, word); get(out, k); out.extend([0x42, 3, 0x86, 0x88]); // word >> (k * 8)
                out.extend([0x3c, 0, 0]); // i64.store8
                get(out, k); out.extend([0x42, 1, 0x7c]); indexed(out, 0x21, k);
                out.extend([0x0c, 0, 0x0b, 0x0b]);
                out.push(0x0b);
                return;
            }
            StorageOp::FillUnchecked => {
                // Arguments have already been evaluated. Zero-stride cells have no bytes to fill.
                if stride == 0 { return; }
                let incoming = incoming.expect("a fill's item");
                let zero = self.temporary(Ty::U64); out.extend([0x42, 0]); indexed(out, 0x21, zero);
                let at = self.proved_cell(out, base, zero, buffer);
                let stride = self.layouts.element_layouts()[buffer as usize].stride;
                let left = self.temporary(Ty::U64); get(out, index); indexed(out, 0x21, left);
                // One-byte cells: eight at a time while eight remain, the byte in every place of
                // one word (a store a byte was 16 instructions a byte, 2026-11-22). The same
                // cells get the same bytes as the loop below, which writes those left over.
                if let ([cell], 1) = (&cells[..], stride)
                    && cell.ty == Ty::Unsigned(Scalar::U8) && cell.byte_offset == 0 && guards[cell.slot as usize].is_empty() {
                    let word = self.temporary(Ty::U64);
                    get(out, incoming + cell.slot); out.push(0x42); signed(out, 255); out.push(0x83);
                    out.push(0x42); signed(out, 0x0101_0101_0101_0101); out.push(0x7e); indexed(out, 0x21, word);
                    out.extend([0x02, 0x40, 0x03, 0x40]);
                    get(out, left); out.extend([0x42, 8, 0x54, 0x0d, 1]); // left < 8: out
                    get(out, at); out.push(0xa7); get(out, word); out.extend([0x37, 0, 0]); // i64.store, byte aligned
                    get(out, at); out.extend([0x42, 8, 0x7c]); indexed(out, 0x21, at);
                    get(out, left); out.extend([0x42, 8, 0x7d]); indexed(out, 0x21, left);
                    out.extend([0x0c, 0, 0x0b, 0x0b]);
                }
                // while left != 0: store at `at`; at += stride; left -= 1
                out.extend([0x02, 0x40, 0x03, 0x40]);
                get(out, left); out.extend([0x50, 0x0d, 1]); // i64.eqz; br_if out
                Self::store_cells(out, &cells, &guards, at, incoming);
                get(out, at); out.push(0x42); signed(out, stride as i64); out.push(0x7c); indexed(out, 0x21, at);
                get(out, left); out.extend([0x42, 1, 0x7d]); indexed(out, 0x21, left);
                out.extend([0x0c, 0, 0x0b, 0x0b]);
                return;
            }
            StorageOp::InitSliceUnchecked => {
                let source = self.capture(out, value.expect("shared source slice"));
                let count = source + 1;
                let target = self.proved_cell(out, base, index, buffer);
                let address = self.temporary(Ty::U64);
                get(out, source); out.push(0xad); indexed(out, 0x21, address);
                self.copy_bytes(out, target, address, count, buffer);
                return;
            }
            StorageOp::CopyIntoUnchecked => {
                let Some(Expr { kind: Value::Aggregate(parts), .. }) = value else { unreachable!("checked: (target, at)") };
                let [target, at] = parts.as_slice() else { unreachable!("checked: (target, at)") };
                self.expr(out, target);
                Self::memory(out, word, false);
                let target_base = self.temporary(Ty::U64); indexed(out, 0x21, target_base);
                let at = self.capture(out, at);
                let to = self.proved_cell(out, target_base, at, buffer);
                let zero = self.temporary(Ty::U64); out.extend([0x42, 0]); indexed(out, 0x21, zero);
                let from = self.proved_cell(out, base, zero, buffer);
                self.copy_bytes(out, to, from, index, buffer);
                return;
            }
            StorageOp::SliceUnchecked => {
                // The first cell's address, then the count; the proof admitted every cell in between.
                let to = self.capture(out, value.expect("a slice's end"));
                let address = self.proved_cell(out, base, index, buffer);
                Self::heap_address(out, address, 0);
                get(out, to); get(out, index); out.push(0x7d);
                return;
            }
            StorageOp::RefUnchecked | StorageOp::MutUnchecked => {
                // The reference is the cell's address; the admitted bound and occupancy make it a value.
                let address = self.proved_cell(out, base, index, buffer);
                Self::heap_address(out, address, 0);
                return;
            }
            StorageOp::ReleaseAllocation | StorageOp::DiscardRangeUnchecked =>
                unreachable!("the allocation release and range discard are emitted above"),
        }
    }
}
