//! Remove earlier stores covered by later writes to a private stack slot.
//! The slot may escape later. Only effects between the stores matter.
use super::inline::field_address;
use cranelift_codegen::ir::{
    Function, InstructionData as Data, MemFlagsData, Opcode as Op, StackSlot, Value,
};

#[derive(Clone, Copy)]
struct Span {
    slot: StackSlot,
    start: u32,
    end: u32,
}

fn span(f: &Function, ptr: Value, offset: i32, width: u32) -> Option<Span> {
    let (slot, base) = field_address(&f.dfg, ptr, true)?;
    let start = u32::try_from(base.checked_add(i64::from(offset))?).ok()?;
    let end = start.checked_add(width)?;
    let layout = &f.sized_stack_slots[slot];
    (layout.key.is_none() && width > 0 && end <= layout.size).then_some(Span { slot, start, end })
}

pub(super) fn run(f: &mut Function, budget: &mut usize, mut details: Option<&mut String>) -> usize {
    let n = f.dfg.num_insts();
    if n > 2048
        || n > *budget
        || f.sized_stack_slots.len() > 64
        || !f.sized_stack_slots.values().any(|s| s.size >= 16)
    {
        return 0;
    }
    *budget -= n;
    let d = &f.dfg;
    let mut covered: Vec<Span> = Vec::new();
    let mut dead = Vec::new();
    for b in f.layout.blocks() {
        covered.clear();
        for i in f.layout.block_insts(b).rev() {
            if d.user_stack_map_entries(i).is_some() {
                return 0;
            }
            let op = d.insts[i].opcode();
            // Alias annotations leave the access semantics unchanged.
            // Determine coverage from the actual slot and byte range,
            // including tagged reads. Keep every other memory flag.
            match d.insts[i] {
                Data::Store {
                    opcode: Op::Store,
                    args: [v, ptr],
                    offset,
                    flags,
                } if d.mem_flags[flags].with_alias_region(None) == MemFlagsData::new() => {
                    let Some(mut w) = span(f, ptr, offset.into(), d.value_type(v).bytes()) else {
                        covered.clear();
                        continue;
                    };
                    if covered
                        .iter()
                        .any(|x| x.slot == w.slot && x.start <= w.start && x.end >= w.end)
                    {
                        dead.push(i);
                        continue;
                    }
                    // Merge adjoining byte intervals. A pair of narrower
                    // stores can completely overwrite one wider initializer.
                    covered.retain(|x| {
                        if x.slot != w.slot || x.end < w.start || w.end < x.start {
                            return true;
                        }
                        w.start = w.start.min(x.start);
                        w.end = w.end.max(x.end);
                        false
                    });
                    if covered.len() < 32 {
                        covered.push(w);
                    }
                }
                Data::Load {
                    opcode: Op::Load,
                    arg,
                    offset,
                    flags,
                } if d.mem_flags[flags].with_alias_region(None) == MemFlagsData::new() => {
                    let width = d.value_type(d.first_result(i)).bytes();
                    if let Some(r) = span(f, arg, offset.into(), width) {
                        covered
                            .retain(|x| x.slot != r.slot || x.end <= r.start || r.end <= x.start);
                    } else {
                        covered.clear();
                    }
                }
                _ if op.can_load()
                    || op.can_trap()
                    || op.other_side_effects()
                    || super::regions::clobber(op)
                    || op.is_terminator() =>
                {
                    covered.clear()
                }
                _ => {}
            }
        }
    }
    for &inst in &dead {
        f.layout.remove_inst(inst);
        if let Some(s) = details.as_deref_mut() {
            use std::fmt::Write;
            if !s.is_empty() {
                s.push(',');
            }
            write!(s, "{inst}=overwritten").unwrap();
        }
    }
    dead.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{
            InstBuilder, StackSlotData, StackSlotKind,
            types::{I32, I64},
        },
    };

    #[test]
    fn only_complete_unobserved_overwrites_remove_an_initializer() {
        for case in [
            "all", "hole", "read", "other", "unknown", "fence", "trap", "budget", "beyond",
            "tagged", "tagged-read", "tagged-other", "tagged-aligned",
        ] {
            let mut f = Function::new();
            let slot =
                f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 24, 3));
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let region = case.starts_with("tagged").then(|| {
                f.dfg.alias_regions.insert(cranelift_codegen::ir::AliasRegionData {
                    user_id: 0,
                    description: "frame".into(),
                })
            });
            let flags = MemFlagsData::new()
                .with_alias_region(region)
                .with_aligned(case == "tagged-aligned");
            let mut c = FuncCursor::new(&mut f).at_bottom(b);
            let addr = c.ins().stack_addr(I64, slot, 0);
            let zero = c.ins().iconst(I64, 0);
            let word = c.ins().iconst(I32, 42);
            let first = c.ins().store(flags, zero, addr, 0);
            match case {
                "read" | "tagged-read" => {
                    c.ins().load(I32, flags, addr, 2);
                }
                "other" | "tagged-other" => {
                    c.ins().load(I64, flags, addr, 8);
                }
                "unknown" => {
                    c.ins().load(I64, flags, zero, 0);
                }
                "beyond" => {
                    c.ins().store(flags, word, addr, 24);
                }
                "fence" => {
                    c.ins().fence();
                }
                "trap" => {
                    c.ins()
                        .trapz(word, cranelift_codegen::ir::TrapCode::unwrap_user(1));
                }
                _ => {}
            }
            c.ins().store(flags, word, addr, 0);
            c.ins()
                .store(flags, word, addr, if case == "hole" { 5 } else { 4 });
            c.ins().return_(&[]);
            let mut budget = if case == "budget" { 1 } else { 128 };
            let expected = matches!(case, "all" | "other" | "tagged" | "tagged-other");
            assert_eq!(
                run(&mut f, &mut budget, None),
                usize::from(expected),
                "{case}"
            );
            assert_eq!(f.layout.inst_block(first).is_none(), expected, "{case}");
        }
    }
}
