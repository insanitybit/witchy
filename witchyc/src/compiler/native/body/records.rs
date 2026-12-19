//! Large records: copied in memory a vector at a time, built where they are
//! to stay, and passed by the address of the caller's copy.
use super::{Body, Expr, Local, Location, Logical, Result, Ty, Value};
use crate::compiler::logical_body::InstanceCall;
use crate::compiler::logical_place::{Place, Projection};
use cranelift_codegen::ir::{
    InstBuilder, InstructionData, MemFlagsData, Opcode, StackSlot, StackSlotData, StackSlotKind, ValueDef,
    types::{I8, I8X16, I16, I32, I64},
};

/// Records of fewer words are as cheap in registers, where the scalar passes
/// can follow each field.
const IN_MEMORY: u32 = 8;

/// Evaluating this neither calls a function nor writes anything.
fn quiet(expr: &Expr, depth: u8) -> bool {
    let plain = |p: &Place| p.projections.iter().all(|step| matches!(step, Projection::Field { .. }));
    match &expr.kind {
        Logical::Unit | Logical::U64(_) | Logical::Bool(_) => true,
        Logical::ReadPlace(p) | Logical::Move { place: p, .. } | Logical::Address(p) => plain(p),
        Logical::Not(a) => depth > 0 && quiet(a, depth - 1),
        Logical::Binary(_, _, a, b) => depth > 0 && quiet(a, depth - 1) && quiet(b, depth - 1),
        _ => false,
    }
}

impl Body<'_, '_> {
    pub(super) fn large(&self, ty: Ty) -> Result<bool> {
        Ok(self.pairs.records && matches!(ty, Ty::Aggregate(_)) && self.layout.lanes(ty)? > IN_MEMORY)
    }

    // An array's literal has its own packed initializers (`store_words`).
    fn record(&self, ty: Ty) -> bool {
        self.layout.types.get(ty).is_some_and(|a| matches!(a.kind, crate::compiler::semantic_types::Kind::Record(_)))
    }

    // The slot an address was made from, if it is one of this frame.
    fn slot_of(&self, mut address: Value) -> Option<StackSlot> {
        let dfg = &self.fb.func.dfg;
        for _ in 0..8 {
            let ValueDef::Result(inst, 0) = dfg.value_def(dfg.resolve_aliases(address)) else { return None };
            match dfg.insts[inst] {
                InstructionData::StackAddr { opcode: Opcode::StackAddr, stack_slot, .. } => return Some(stack_slot),
                InstructionData::Binary { opcode: Opcode::Iadd, args: [base, _] } => address = base,
                _ => return None,
            }
        }
        None
    }

    // Two places of one type are the same place or share no byte, so each
    // chunk can be stored before the next is read. Padding is not copied.
    fn copy_record(&mut self, from: Value, to: Value, ty: Ty) -> Result<()> {
        let storage = self.layout.storage(ty)?;
        let mut cells = storage.cells.iter().peekable();
        while let Some(first) = cells.next() {
            let start = first.offset;
            let mut end = start + u32::from(first.bytes);
            while let Some(next) = cells.next_if(|cell| cell.offset == end) {
                end += u32::from(next.bytes);
            }
            let mut at = start;
            for part in [I8X16, I64, I32, I16, I8] {
                while end - at >= part.bytes() {
                    let value = self.fb.ins().load(part, MemFlagsData::new(), from, at as i32);
                    self.fb.ins().store(MemFlagsData::new(), value, to, at as i32);
                    at += part.bytes();
                }
            }
        }
        Ok(())
    }

    /// Evaluates a value into storage that nothing read by the value overlaps,
    /// unless it is exactly the place the value is read from.
    pub(super) fn store_value(&mut self, to: Value, expr: &Expr) -> Result<()> {
        if self.large(expr.ty)? {
            match &expr.kind {
                Logical::Aggregate(fields) if self.record(expr.ty) => {
                    for (ordinal, value) in fields.iter().enumerate() {
                        let offset = self.layout.field(expr.ty, ordinal as u32)?.byte_offset;
                        let at = if offset == 0 { to } else { self.fb.ins().iadd_imm_s(to, i64::from(offset)) };
                        self.store_value(at, value)?;
                    }
                    return Ok(());
                }
                Logical::ReadPlace(place) | Logical::Move { place, .. } => {
                    let location = self.locate(place)?;
                    if let Location::Address(from, ty) = location {
                        return self.copy_record(from, to, ty);
                    }
                    let values = self.read_location(location)?;
                    return self.store_typed(to, expr.ty, &values);
                }
                Logical::Call(call)
                    if self.functions[call.instance.expect("specialized call") as usize].indirect_result() =>
                {
                    self.emit_call(call, Some(to))?;
                    return Ok(());
                }
                _ => {}
            }
        }
        let values = self.abi_lanes(expr)?;
        self.store_typed(to, expr.ty, &values)
    }

    /// A whole private local: its initializer, or the copy of another record.
    pub(super) fn record_into_local(&mut self, id: u32, value: &Expr, initial: bool) -> Result<bool> {
        // Local arrays already went through array_move and numeric_snapshot.
        // Honor their layout, size and work limits even when a record can
        // copy an array field directly into its destination.
        if !self.large(value.ty)?
            || !self.record(value.ty)
            || !matches!(self.locals[id as usize], Local::Stack(_, ty) if ty == value.ty)
            || !match value.kind {
                Logical::ReadPlace(_) | Logical::Move { .. } => true,
                // An assigned record can be made of its own former fields.
                Logical::Aggregate(_) => initial,
                _ => false,
            }
        {
            return Ok(false);
        }
        let to = self.local_address(id)?;
        self.store_value(to, value)?;
        self.forget_local(id);
        Ok(true)
    }

    // The storage of a local can stand for the argument if nothing changes
    // it between here and the end of the call. Only the callee's own
    // arguments and what is evaluated after this one could.
    fn lent_argument(&mut self, call: &InstanceCall, i: usize, destination: Option<Value>) -> Result<Option<Value>> {
        let arg = &call.args[i];
        let (Logical::ReadPlace(place) | Logical::Move { place, .. }) = &arg.kind else { return Ok(None) };
        if place.pointer
            || !matches!(self.locals[place.root as usize], Local::Stack(..) | Local::Address(..))
            || !place.projections.iter().all(|step| matches!(step, Projection::Field { .. }))
        {
            return Ok(None);
        }
        if self.addressed.contains(&place.root) {
            if !call.args[i + 1..].iter().all(|later| quiet(later, 4)) {
                return Ok(None);
            }
            // A moved value has no loan left. A copied one can still be
            // lent to the callee through another argument.
            let lends = |ty| !(self.layout.is_plain_data(ty)
                || matches!(ty, Ty::Borrow { mutable: false, pointee } if self.layout.is_plain_data(pointee.ty())));
            if self.layout.types.properties(arg.ty).copy
                && call.args.iter().enumerate().any(|(j, other)| j != i && lends(other.ty))
            {
                return Ok(None);
            }
        }
        // `b = step(b)`: the callee must not read the result it is writing.
        if let (Local::Stack(slot, _), Some(to)) = (self.locals[place.root as usize], destination)
            && self.slot_of(to) == Some(slot)
        {
            return Ok(None);
        }
        Ok(Some(self.place(place)?))
    }

    /// The address to pass for an `Input::Address` argument. A temporary copy
    /// is added to `taken`, to be used again once the call has returned.
    pub(super) fn record_argument(
        &mut self, call: &InstanceCall, i: usize, destination: Option<Value>, taken: &mut Vec<(Ty, StackSlot)>,
    ) -> Result<Value> {
        if let Some(address) = self.lent_argument(call, i, destination)? {
            return Ok(address);
        }
        let arg = &call.args[i];
        let slot = match self.spare_slots.iter().position(|&(ty, _)| ty == arg.ty) {
            Some(at) => self.spare_slots.swap_remove(at).1,
            None => {
                // The words it replaces had no logical frame charge either.
                let storage = self.layout.storage(arg.ty)?;
                let slot = self.fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    storage.size.max(1),
                    storage.align.trailing_zeros() as u8,
                ));
                self.argument_slots.push(slot);
                slot
            }
        };
        taken.push((arg.ty, slot));
        let address = self.fb.ins().stack_addr(I64, slot, 0);
        self.store_value(address, arg)?;
        Ok(address)
    }
}
