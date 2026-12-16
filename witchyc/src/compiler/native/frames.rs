//! Final physical slot compaction after all consumers of the original
//! addresses have finished. Admission and inline charges remain unchanged.
use cranelift_codegen::ir::{Function, InstructionData, Opcode, ValueDef};

mod unread;
pub(super) use unread::plain_read;

pub(super) fn compact(
    f: &mut Function,
    fuel: &mut usize,
    eliminate: bool,
    mut log: Option<&mut String>,
) -> (&'static str, usize, usize) {
    let n = f.sized_stack_slots.len();
    if n > 64 || f.dfg.num_insts() > 2048 || f.dfg.num_values() > 4096 {
        return ("size", 0, 0);
    }
    let cost = n + f.dfg.num_insts() * 2;
    if cost > *fuel {
        return ("budget", 0, 0);
    }
    *fuel -= cost;
    if f.sized_stack_slots.values().any(|slot| slot.key.is_some()) {
        return ("metadata", 0, 0);
    }
    let mut operands = 8192;
    let mut live = 0u64;
    let mut accesses = eliminate.then(unread::Accesses::new);
    for block in f.layout.blocks() {
        for inst in f.layout.block_insts(block) {
            if f.dfg.user_stack_map_entries(inst).is_some() {
                return ("stack-map", 0, 0);
            }
            if let Some(slot) = f.dfg.insts[inst].stack_slot()
                && f.dfg.insts[inst].opcode() != Opcode::StackAddr
            {
                live |= 1 << slot.as_u32();
                if let Some(table) = &mut accesses {
                    table.escape(slot);
                }
            }
            // Include block arguments, calls, escaping and derived addresses.
            for (index, v) in f.dfg.inst_values(inst).enumerate() {
                if *fuel == 0 || operands == 0 {
                    return ("budget", 0, 0);
                }
                *fuel -= 1;
                operands -= 1;
                if let Some(table) = &mut accesses {
                    table.observe(f, inst, index, v);
                } else if let ValueDef::Result(def, _) = f.dfg.value_def(f.dfg.resolve_aliases(v))
                    && let Some(slot) = f.dfg.insts[def].stack_slot()
                {
                    live |= 1 << slot.as_u32();
                }
            }
        }
    }
    // Do not mutate anything until every use has been checked.
    let (live, stores) = match accesses {
        Some(table) => table.apply(f, log.as_deref_mut()),
        None => (live, 0),
    };
    let removed = n - live.count_ones() as usize;
    if removed == 0 {
        return (if stores == 0 { "live" } else { "applied" }, 0, stores);
    }
    // Preserve relative order and alignment. The new index is the number
    // of surviving slots below the old index.
    let mut block = f.layout.entry_block();
    while let Some(b) = block {
        block = f.layout.next_block(b);
        let mut next = f.layout.first_inst(b);
        while let Some(i) = next {
            next = f.layout.next_inst(i);
            if let InstructionData::StackAddr { stack_slot, .. } = &mut f.dfg.insts[i] {
                let bit = 1u64 << stack_slot.as_u32();
                if live & bit == 0 {
                    f.layout.remove_inst(i);
                } else {
                    *stack_slot =
                        cranelift_codegen::ir::StackSlot::from_u32((live & (bit - 1)).count_ones());
                }
            }
        }
    }
    let old = std::mem::take(&mut f.sized_stack_slots);
    for (slot, data) in old {
        if live & (1 << slot.as_u32()) != 0 {
            f.sized_stack_slots.push(data);
        } else if let Some(s) = log.as_deref_mut() {
            use std::fmt::Write;
            if !s.is_empty() {
                s.push(',');
            }
            write!(s, "{slot}={}", data.size).unwrap();
        }
    }
    ("applied", removed, stores)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, StackSlotData, StackSlotKind, types::I64},
    };

    #[test]
    fn remaps_live_branch_argument_only_after_full_preflight() {
        let mut f = Function::new();
        let first =
            f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let second =
            f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 32, 4));
        let entry = f.dfg.make_block();
        let exit = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(exit);
        f.dfg.append_block_param(exit, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        pos.ins().stack_addr(I64, first, 0);
        let addr = pos.ins().stack_addr(I64, second, 8);
        pos.ins().jump(exit, &[addr.into()]);
        FuncCursor::new(&mut f).at_bottom(exit).ins().return_(&[]);
        let before = f.display().to_string();
        let mut fuel = 2 + 2 * f.dfg.num_insts();
        assert_eq!(compact(&mut f, &mut fuel, true, None), ("budget", 0, 0));
        assert_eq!(before, f.display().to_string());
        let mut fuel = 100;
        assert_eq!(compact(&mut f, &mut fuel, true, None), ("applied", 1, 0));
        let slot = &f.sized_stack_slots[first];
        assert_eq!((slot.size, slot.align_shift), (32, 4));
        let i = f.layout.first_inst(entry).unwrap();
        assert_eq!(f.dfg.insts[i].stack_slot(), Some(first));
        assert_eq!(f.dfg.first_result(i), addr);
        assert_eq!(compact(&mut f, &mut fuel, true, None), ("live", 0, 0));
    }
}
