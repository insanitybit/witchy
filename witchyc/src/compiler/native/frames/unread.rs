//! A nonescaping slot's only observers are its loads. Collect byte ranges
//! over the whole body, including loop backedges and divergent paths. A
//! store needs no dominance proof if every possible reader is disjoint.
use super::super::inline::field_address;
use cranelift_codegen::ir::{
    Function, Inst, InstructionData as Data, MemFlagsData, Opcode as Op, StackSlot, Value,
};

// Small records get a bit per byte, larger arrays a bit per word. Coarser
// masks only keep more stores. Keep gaps and partial overlaps conservative.
fn range(size: u32, base: i64, offset: i32, width: u32) -> Option<u64> {
    let start = u32::try_from(base.checked_add(i64::from(offset))?).ok()?;
    let end = start.checked_add(width)?;
    if end > size || width == 0 {
        return None;
    }
    if size > 512 {
        return Some(u64::MAX);
    }
    let shift = if size > 64 { 3 } else { 0 };
    let first = start >> shift;
    let last = (end - 1) >> shift;
    Some((u64::MAX << first) & (u64::MAX >> (63 - last)))
}

// A call can write the result area and the caller can then ignore some
// fields. Dropping the loads needs only a proof that they cannot trap.
// The address can escape here, unlike the test for dropping a store.
pub(in crate::compiler::native) fn plain_read(f: &Function, i: Inst) -> bool {
    let d = &f.dfg;
    let Data::Load {
        opcode: Op::Load,
        arg,
        offset,
        flags,
    } = d.insts[i]
    else {
        return false;
    };
    if d.mem_flags[flags].with_alias_region(None) != MemFlagsData::new() {
        return false;
    }
    let Some((slot, base)) = field_address(d, arg, true) else {
        return false;
    };
    let width = d.value_type(d.first_result(i)).bytes();
    let data = &f.sized_stack_slots[slot];
    data.key.is_none() && range(data.size, base, offset.into(), width).is_some()
}

pub(super) struct Accesses {
    reads: [u64; 64],
    stores: Vec<(Inst, StackSlot, u64)>,
    derived: Vec<(Inst, StackSlot)>,
}

impl Accesses {
    pub(super) fn new() -> Self {
        Self {
            reads: [0; 64],
            stores: Vec::new(),
            derived: Vec::new(),
        }
    }

    pub(super) fn escape(&mut self, slot: StackSlot) {
        self.reads[slot.as_u32() as usize] = u64::MAX;
    }

    pub(super) fn observe(&mut self, f: &Function, i: Inst, index: usize, arg: Value) {
        let d = &f.dfg;
        let Some((slot, base)) = field_address(d, arg, true) else {
            return;
        };
        let seen = &mut self.reads[slot.as_u32() as usize];
        if *seen == u64::MAX {
            return;
        }
        let size = f.sized_stack_slots[slot].size;
        let plain = |flags| d.mem_flags[flags].with_alias_region(None) == MemFlagsData::new();
        match d.insts[i] {
            Data::Load {
                opcode: Op::Load,
                offset,
                flags,
                ..
            } if plain(flags)
                && let Some(bits) = range(
                    size,
                    base,
                    offset.into(),
                    d.value_type(d.first_result(i)).bytes(),
                ) =>
            {
                *seen |= bits;
            }
            Data::Store {
                opcode: Op::Store,
                args,
                offset,
                flags,
            } if index == 1
                && plain(flags)
                && let Some(bits) =
                    range(size, base, offset.into(), d.value_type(args[0]).bytes()) =>
            {
                self.stores.push((i, slot, bits));
            }
            // Re-resolve the result too. If the chain exceeds the depth
            // limit or the offset is dynamic, the input escapes here.
            Data::Binary {
                opcode: Op::Iadd, ..
            } if index == 0 && field_address(d, d.first_result(i), true).is_some() => {
                self.derived.push((i, slot));
            }
            // Includes use as the value being stored, call arguments,
            // branch arguments, partial stores and nonstandard flags.
            _ => *seen = u64::MAX,
        }
    }

    pub(super) fn apply(self, f: &mut Function, mut log: Option<&mut String>) -> (u64, usize) {
        let mut live = 0;
        for (n, mask) in self.reads.iter().enumerate() {
            if *mask != 0 {
                live |= 1u64 << n;
            }
        }
        let mut erased = 0;
        for (i, slot, bits) in self.stores {
            if self.reads[slot.as_u32() as usize] & bits != 0 {
                continue;
            }
            f.layout.remove_inst(i);
            erased += 1;
            if let Some(log) = log.as_deref_mut() {
                use std::fmt::Write;
                if !log.is_empty() {
                    log.push(',');
                }
                write!(log, "{i}=unread").unwrap();
            }
        }
        for (i, slot) in self.derived {
            if live & (1u64 << slot.as_u32()) == 0 {
                f.layout.remove_inst(i);
            }
        }
        (live, erased)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{
            InstBuilder, StackSlotData, StackSlotKind,
            types::{I8, I64},
        },
    };

    #[test]
    fn unused_slot_loads_must_be_total() {
        use super::super::super::{alias::Flow, scalar};
        for enabled in [false, true] {
            let mut f = Function::new();
            let slot =
                f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 24, 3));
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let index = f.dfg.append_block_param(entry, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let flags = MemFlagsData::new();
            let base = c.ins().stack_addr(I64, slot, 0);
            let offset = c.ins().iconst(I64, 8);
            let field = c.ins().iadd(base, offset);
            let dynamic = c.ins().iadd(base, index);
            let result = c.ins().load(I64, flags, base, 0);
            let dead = c.ins().load(I64, flags, field, 8);
            let observed = [
                result,
                c.ins().load(I64, flags, field, 9),
                c.ins().load(I8, flags, field, -9),
                c.ins().load(I8, flags, dynamic, 0),
                c.ins().load(I64, flags.with_aligned(true), field, 1),
                c.ins().load(I64, flags, index, 0),
            ];
            c.ins().return_(&[result]);
            let mut counts = scalar::Counts {
                stack_reads: enabled,
                ..Default::default()
            };
            let flow = Flow::new(&f);
            scalar::run(&mut f, &flow, &mut counts, &mut 1000, true, false);
            let live = |v| {
                f.layout
                    .inst_block(f.dfg.value_def(v).unwrap_inst())
                    .is_some()
            };
            assert_eq!(live(dead), !enabled);
            assert!(observed.into_iter().all(live));
        }
    }

    #[test]
    fn privacy_must_cover_all_uses_and_bytes() {
        for case in [
            "overlap", "neighbor", "derived", "dynamic", "escape", "deep", "end", "aligned",
            "disabled",
        ] {
            let mut f = Function::new();
            let slot =
                f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 64, 3));
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let index = f.dfg.append_block_param(entry, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let base = c.ins().stack_addr(I64, slot, 0);
            let offset = c.ins().iconst(I64, 8);
            let addr = c.ins().iadd(base, offset);
            let flags = MemFlagsData::new();
            let write = c
                .ins()
                .store(flags.with_aligned(case == "aligned"), index, addr, 0);
            match case {
                "overlap" => {
                    c.ins().load(I8, flags, base, 15);
                }
                "neighbor" => {
                    c.ins().load(I8, flags, base, 16);
                }
                "dynamic" => {
                    c.ins().iadd(addr, index);
                }
                "escape" => {
                    c.ins().store(flags, addr, index, 0);
                }
                "deep" => {
                    let mut at = addr;
                    for _ in 0..8 {
                        at = c.ins().iadd(at, offset);
                    }
                    c.ins().load(I8, flags, at, -64);
                }
                "end" => {
                    c.ins().store(flags, index, addr, 50);
                }
                _ => {}
            }
            c.ins().return_(&[]);
            let (_, slots, stores) =
                super::super::compact(&mut f, &mut 512, case != "disabled", None);
            assert_eq!(slots, usize::from(case == "derived"), "{case}");
            let erased = matches!(case, "derived" | "neighbor");
            assert_eq!(stores, usize::from(erased), "{case}");
            assert_eq!(f.layout.inst_block(write).is_none(), erased, "{case}");
            if slots != 0 {
                assert!(
                    f.layout
                        .block_insts(entry)
                        .all(|i| !matches!(f.dfg.insts[i].opcode(), Op::Iadd | Op::StackAddr))
                );
            }
        }
        assert_eq!(range(64, 0, 0, 64), Some(u64::MAX));
        assert_eq!(range(512, 0, 511, 1), Some(1 << 63));
        assert_eq!(range(512, 0, 7, 2), Some(3));
        assert_eq!(range(64, 1, -2, 1), None);
        assert_eq!(range(512, 511, 0, 2), None);
    }
}
