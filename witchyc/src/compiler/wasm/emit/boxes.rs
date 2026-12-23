use super::*;

impl Emitter<'_> {
    /// Store a value held in locals from `source` into a heap cell: only live variants' cells.
    pub(super) fn store_cells(out: &mut Vec<u8>, cells: &[crate::compiler::wasm::cell::Cell], guards: &[Vec<(u32, u8)>], address: u32, source: u32) {
        for cell in cells {
            let guard = &guards[cell.slot as usize];
            if !guard.is_empty() { Self::live(out, guard, &mut |out, tag| get(out, source + tag)); out.extend([0x04, 0x40]); }
            Self::heap_address(out, address, cell.byte_offset);
            get(out, source + cell.slot); Self::memory(out, cell.ty, true);
            if !guard.is_empty() { out.push(0x0b); }
        }
    }
    /// Load a heap cell's value, onto the stack or into locals from `into`. A variant's cell that is
    /// not live holds another variant's bytes, and reads as zero.
    pub(super) fn load_cells(out: &mut Vec<u8>, cells: &[crate::compiler::wasm::cell::Cell], guards: &[Vec<(u32, u8)>], address: u32, into: Option<u32>) {
        let at: BTreeMap<u32, u64> = cells.iter().map(|cell| (cell.slot, cell.byte_offset)).collect();
        for cell in cells {
            Self::heap_address(out, address, cell.byte_offset);
            Self::memory(out, cell.ty, false);
            let guard = &guards[cell.slot as usize];
            if !guard.is_empty() {
                Self::zero_carrier(out, cell.ty);
                Self::live(out, guard, &mut |out, tag| { Self::heap_address(out, address, at[&tag]); Self::memory(out, Ty::Tag, false); });
                out.push(0x1b);
            }
            if let Some(into) = into { indexed(out, 0x21, into + cell.slot); }
        }
    }
    fn box_word(&mut self, out: &mut Vec<u8>, op: crate::compiler::operations::BoxOp, owner: &Expr) -> u32 {
        if op == crate::compiler::operations::BoxOp::IntoInner {
            self.expr(out, owner);
        } else if let Value::Address(place) = &owner.kind {
            // Only the internal address word is read. The checked loan stays live
            // for exactly the same scope even if the place resides in a local.
            self.read_place(out, place);
        } else {
            self.expr(out, owner);
            Self::memory(out, Ty::OwnedBox, false);
        }
        let word = self.temporary(Ty::U64);
        indexed(out, 0x21, word);
        word
    }
    fn release_box(&self, out: &mut Vec<u8>, address: u32, id: u32) {
        get(out, address); out.push(0x42);
        signed(out, self.layouts.element_layouts()[id as usize].stride as i64);
        call(out, self.indices.release);
    }
    pub(super) fn box_operation(&mut self, out: &mut Vec<u8>, op: crate::compiler::operations::BoxOp, id: u32, args: &[Expr], result: Ty) {
        use crate::compiler::operations::BoxOp;
        if op == BoxOp::FreshPosition {
            self.expr(out, &args[0]);
            Self::memory(out, Ty::Allocator, false);
            out.push(0x42);
            signed(out, crate::compiler::wasm::allocator::POSITION_REQUEST as i64);
            out.extend([0x42, 0]);
            call(out, self.indices.try_alloc);
            out.push(0x1a); // inactive error
            let word = self.temporary(Ty::U64);
            indexed(out, 0x21, word);
            out.push(0x1a); // tag; a failed request yields zero
            get(out, word);
            return;
        }
        let layout = &self.layouts.element_layouts()[id as usize];
        let element = layout.element;
        if op == BoxOp::TryGrow {
            self.grow_array(out, id, args, result);
            return;
        }
        if op == BoxOp::AllocateOwned {
            let request = crate::compiler::wasm::allocator::allocation_layout(layout.stride, layout.alignment);
            self.expr(out, &args[0]);
            Self::memory(out, Ty::Allocator, false);
            let given = self.capture(out, &args[1]);
            out.push(0x42); signed(out, request as i64);
            out.extend([0x42, 1]);
            call(out, self.indices.try_alloc);
            out.push(0x1a); // error code; the source error arm returns the whole input
            let address = self.temporary(Ty::U64);
            indexed(out, 0x21, address);
            if element == Ty::Unit {
                // Result<Box<()>, ()> uses the non-null box as its sole carrier.
                out.push(0x1a);
                get(out, address);
                return;
            }
            let output = self.result_locals(out, result);
            self.tag_word(output);
            indexed(out, 0x22, output); // allocator's tag
            out.extend([0x45, 0x04, 0x40]);
            Self::store_cells(out, &self.layouts.cells(element).expect("box cells"), &self.layouts.guards(element), address, given);
            get(out, address); indexed(out, 0x21, output + 1);
            out.push(0x05);
            for slot in 0..self.layouts.flat(element).len() as u32 {
                get(out, given + slot); indexed(out, 0x21, output + 2 + slot);
            }
            out.push(0x0b);
            for slot in 0..self.layouts.flat(result).len() as u32 { get(out, output + slot); }
            return;
        }
        if op == BoxOp::AllocateWith {
            // As `AllocateOwned`, except that the value is made only once the allocation is
            // there: the work's call runs in the success arm and is stored straight in.
            let request = crate::compiler::wasm::allocator::allocation_layout(layout.stride, layout.alignment);
            self.expr(out, &args[0]);
            Self::memory(out, Ty::Allocator, false);
            out.push(0x42); signed(out, request as i64);
            out.extend([0x42, 1]);
            call(out, self.indices.try_alloc);
            out.push(0x1a); // error code
            let address = self.temporary(Ty::U64);
            indexed(out, 0x21, address);
            // `Result<Box<T>, ()>` is its box alone, zero for `Err(())`.
            debug_assert_eq!(self.layouts.flat(result).len(), 1);
            out.push(0x1a); // allocator's tag
            get(out, address);
            out.extend([0x50, 0x45, 0x04, 0x40]); // a box: make the value in it
            let given = self.capture(out, &args[1]);
            Self::store_cells(out, &self.layouts.cells(element).expect("box cells"), &self.layouts.guards(element), address, given);
            out.push(0x0b);
            get(out, address);
            return;
        }
        if op == BoxOp::AddressOf {
            self.expr(out, &args[0]);
            out.push(0xad); // i64.extend_i32_u: an address as a word
            return;
        }
        if op == BoxOp::WrappingAdd {
            self.expr(out, &args[0]);
            self.expr(out, &args[1]);
            out.push(0x42);
            signed(out, self.layouts.element_layouts()[id as usize].stride as i64);
            out.extend([0x7e, 0x7c, 0xa7, 0xad]); // multiply, add, wrap to memory32 and zero-extend
            return;
        }
        // A `GhostCell<G, T>`'s value is at the cell's own address.
        if op == BoxOp::GhostMut {
            self.expr(out, &args[0]);
            return;
        }
        if op == BoxOp::FromLoan {
            self.expr(out, &args[0]);
            out.push(0xad); // i64.extend_i32_u, the raw pointer register carrier
            return;
        }
        if op == BoxOp::FromAllocation {
            // Reading the allocation's address does not access any element.
            debug_assert!(self.layouts.element_layouts()[id as usize].allocation);
            let word = self.box_word(out, op, &args[0]);
            get(out, word);
            return;
        }
        if matches!(op, BoxOp::PointerAddress | BoxOp::IntoWord | BoxOp::FromWord) {
            // A box, its address and a word are one carrier.
            self.expr(out, &args[0]);
            return;
        }
        if op == BoxOp::AskToken {
            self.expr(out, &args[0]);
            out.push(0x42); signed(out, crate::compiler::operations::SCHEDULER_TOKENS as i64); out.push(0x7c);
            return;
        }
        if op == BoxOp::PauseToken {
            self.expr(out, &args[0]);
            let given = self.temporary(Ty::U64);
            indexed(out, 0x21, given);
            get(out, given);
            get(out, given); out.extend([0x42, 60, 0x88, 0x42, 3, 0x51, 0xad, 0x42, 60, 0x86]);
            out.push(0x7d);
            indexed(out, 0x22, given);
            // A waiter's entry, alone or after ALSO: bit 58 goes.
            get(out, given); out.extend([0x42, 58, 0x88, 0x42, 55, 0x83, 0x42, 1, 0x51, 0xad, 0x42, 58, 0x86]);
            out.push(0x7d);
            return;
        }
        if op == BoxOp::Enclosing {
            // The membership proof binds operand 2 to an initialized parent
            // focus. All other operands are checked, immutable projections.
            self.expr(out, &args[2]);
            out.push(0xa7);
            return;
        }
        if matches!(op, BoxOp::FollowLoan | BoxOp::FollowLoanMut) {
            self.expr(out, &args[0]);
            out.push(0x1a);
            self.expr(out, &args[1]);
            out.push(0xa7);
            return;
        }
        if matches!(op, BoxOp::Follow | BoxOp::FollowMut) {
            // The proof ties the raw pointer to the loan's live allocation.
            // Forming a fixed projection has no runtime effects. An indexed
            // place still evaluates its index (which may itself call or trap).
            if !matches!(&args[0].kind, Value::Address(p) if p.static_offsets().is_some()) {
                self.expr(out, &args[0]);
                out.push(0x1a);
            }
            self.expr(out, &args[1]); out.push(0xa7);
            return;
        }
        // `Cell<T>`'s value, copied out of or into the cell a shared reference designates: the
        // reference is the cell's address, and its one field is at offset 0.
        if matches!(op, BoxOp::CellGet | BoxOp::CellSet | BoxOp::CellReplace) {
            self.expr(out, &args[0]);
            out.push(0xad);
            let address = self.temporary(Ty::U64);
            indexed(out, 0x21, address);
            let cells = self.layouts.cells(element).expect("cell value cells");
            let guards = self.layouts.guards(element);
            if op != BoxOp::CellGet {
                let given = self.capture(out, &args[1]);
                // What was held is left on the stack, the result.
                if op == BoxOp::CellReplace { Self::load_cells(out, &cells, &guards, address, None); }
                Self::store_cells(out, &cells, &guards, address, given);
            } else {
                Self::load_cells(out, &cells, &guards, address, None);
            }
            return;
        }
        // Permission tokens (concrete.rs `token`): only the pointer and a stored value remain.
        if matches!(op, BoxOp::TokenBorrow | BoxOp::TokenBorrowMut) {
            self.expr(out, &args[0]);
            out.push(0xa7);
            return;
        }
        if matches!(op, BoxOp::TokenInit | BoxOp::TokenTake | BoxOp::PoolClaim) {
            self.expr(out, &args[0]);
            let address = self.temporary(Ty::U64);
            indexed(out, 0x21, address);
            let cells = self.layouts.cells(element).expect("token cells");
            let guards = self.layouts.guards(element);
            if op == BoxOp::PoolClaim {
                // The claimed cell is given its value, then lent: the reference is its address.
                let given = self.capture(out, &args[1]);
                Self::store_cells(out, &cells, &guards, address, given);
                get(out, address);
                out.push(0xa7);
            } else if op == BoxOp::TokenInit {
                let given = self.capture(out, &args[1]);
                Self::store_cells(out, &cells, &guards, address, given);
            } else {
                Self::load_cells(out, &cells, &guards, address, None);
            }
            return;
        }
        // An `Rc<T>`'s handles (library/wasm-counted.wy): the count is the record's first cell.
        if matches!(op, BoxOp::CountedShare | BoxOp::CountedEnd) {
            let address = if op == BoxOp::CountedShare {
                self.box_word(out, op, &args[0])
            } else {
                self.expr(out, &args[0]);
                let address = self.temporary(Ty::U64);
                indexed(out, 0x21, address);
                address
            };
            let count = self.layouts.cells(element).expect("counted cells")[0];
            debug_assert_eq!(count.slot, 0);
            let left = self.temporary(Ty::U64);
            Self::heap_address(out, address, count.byte_offset);
            Self::memory(out, count.ty, false);
            out.push(0x42);
            signed(out, if op == BoxOp::CountedShare { 1 } else { -1 });
            out.push(0x7c);
            indexed(out, 0x21, left);
            Self::heap_address(out, address, count.byte_offset);
            get(out, left);
            Self::memory(out, count.ty, true);
            if op == BoxOp::CountedShare {
                get(out, address);
            } else {
                // `Result<Box<_>, ()>` is its box alone, zero for `Err(())`.
                debug_assert_eq!(self.layouts.flat(result).len(), 1);
                out.extend([0x42, 0]);
                get(out, address);
                get(out, left);
                out.extend([0x50, 0x45, 0x1b]); // others are left: no box
            }
            return;
        }
        let address = self.box_word(out, op, &args[0]);
        if op == BoxOp::IntoInner {
            Self::load_cells(out, &self.layouts.cells(element).expect("box cells"), &self.layouts.guards(element), address, None);
            self.release_box(out, address, id);
            return;
        }
        get(out, address);
        if matches!(op, BoxOp::BorrowOwned | BoxOp::BorrowOwnedMut) { out.push(0xa7); }
    }
    pub(super) fn heap_address(out: &mut Vec<u8>, address: u32, byte_offset: u64) {
        get(out, address);
        // checked slot success, or proof-admitted unchecked index + typed extent; no add for 0.
        if byte_offset != 0 { out.push(0x42); signed(out, byte_offset as i64); out.push(0x7c); }
        out.push(0xa7);
    }
}
