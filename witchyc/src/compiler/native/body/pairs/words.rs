//! Form dense accesses only after private fields have had the opportunity
//! to disappear. Re-establish each proposed access in the current body.
use super::{Pairs, Word};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Function, Inst, InstBuilder, InstructionData as Data, MemFlagsData, Opcode as Op, Value,
        ValueDef,
        types::{I16, I32, I64},
    },
};

// Two adjacent halves of the same indexed word. Widening lets the
// machine fold the index shift into a single memory operand. Recheck
// the access even on paths introduced by inlining. The two transfers
// touch every byte and must occur on exactly the same scalar path.
fn indexed(f: &mut Function, first: Inst, second: Inst) -> Option<bool> {
    let d = &f.dfg;
    let access = |i: Inst| {
        let (v, base, offset, flags, load) = match d.insts[i] {
            Data::Load {
                opcode: Op::Load,
                arg,
                offset,
                flags,
            } => (d.first_result(i), arg, offset, flags, true),
            Data::Store {
                opcode: Op::Store,
                args: [v, ptr],
                offset,
                flags,
            } => (v, ptr, offset, flags, false),
            _ => return None,
        };
        if d.value_type(v) != I32 || d.user_stack_map_entries(i).is_some() {
            return None;
        }
        Some((
            v,
            d.resolve_aliases(base),
            i32::from(offset),
            d.mem_flags[flags],
            load,
        ))
    };
    let (a, base, 0, flags, load) = access(first)? else {
        return None;
    };
    // Two live, adjacent cells proved accessible at this site cover
    // the entire word. Preserve both the alias and movement restrictions.
    let plain = flags.with_alias_region(None);
    if flags.alias_region().is_none()
        || !(plain == MemFlagsData::new() || load && plain == MemFlagsData::new().with_notrap())
    {
        return None;
    }
    let (b, ptr, 4, other, read) = access(second)? else {
        return None;
    };
    if read != load || ptr != base || other != flags {
        return None;
    }
    let binary = |v, op| {
        let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else {
            return None;
        };
        match d.insts[i] {
            Data::Binary { opcode, args } if op == opcode => Some(args),
            _ => None,
        }
    };
    let [_, scaled] = binary(base, Op::Iadd)?;
    let [_, shift] = binary(scaled, Op::Ishl)?;
    if literal(f, shift)? != 3 {
        return None;
    }
    let loc = f.srcloc(first);
    if load {
        let mut c = FuncCursor::new(f).at_inst(first).with_srcloc(loc);
        let word = c.ins().load(I64, flags, base, 0);
        let high = c.ins().ushr_imm_s(word, 32);
        for (i, arg) in [(first, word), (second, high)] {
            c.func.dfg.insts[i] = Data::Unary {
                opcode: Op::Ireduce,
                arg,
            };
        }
    } else {
        let folded = literal(f, a).zip(literal(f, b));
        let mut c = FuncCursor::new(f).at_inst(second).with_srcloc(loc);
        let word = if let Some((a, b)) = folded {
            let bits = (a & u64::from(u32::MAX)) | (b << 32);
            c.ins().iconst(I64, bits as i64)
        } else {
            let a = c.ins().uextend(I64, a);
            let b = c.ins().uextend(I64, b);
            let high = c.ins().ishl_imm_s(b, 32);
            c.ins().bor(high, a)
        };
        c.ins().store(flags, word, base, 0);
        f.layout.remove_inst(first);
        f.layout.remove_inst(second);
    }
    Some(load)
}

fn literal(f: &Function, v: Value) -> Option<u64> {
    let d = &f.dfg;
    let result = |v| match d.value_def(d.resolve_aliases(v)) {
        ValueDef::Result(i, 0) => Some(i),
        _ => None,
    };
    let mut i = result(v)?;
    if let Data::Unary {
        opcode: Op::Ireduce,
        arg,
    } = d.insts[i]
    {
        i = result(arg)?;
    }
    match d.insts[i] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits() as u64),
        _ => None,
    }
}

impl Word {
    fn apply(&self, f: &mut Function) -> Option<()> {
        let d = &f.dfg;
        if self.first.as_u32() as usize >= d.num_insts()
            || f.layout.inst_block(self.first).is_none()
        {
            return None;
        }
        let mut writes = [self.first; 8];
        let stores = writes.get_mut(..usize::from(self.cells))?;
        let mut at = self.first;
        let mut target = None;
        let mut start = 0;
        let mut bits = 0;
        for (k, store) in stores.iter_mut().enumerate() {
            if k != 0 {
                at = f.layout.next_inst(at)?;
                // Lowering may truncate a word to the field width.
                if matches!(d.insts[at].opcode(), Op::Ireduce | Op::Iconst) {
                    at = f.layout.next_inst(at)?;
                }
            }
            let Data::Store {
                opcode: Op::Store,
                args: [value, ptr],
                offset,
                flags,
            } = d.insts[at]
            else {
                return None;
            };
            let dest = (d.resolve_aliases(ptr), flags);
            let ty = d.value_type(value);
            let width = ty.bytes();
            if target.replace(dest).is_some_and(|p| p != dest)
                || d.user_stack_map_entries(at).is_some()
                || d.mem_flags[flags].with_alias_region(None) != MemFlagsData::new()
                || i32::from(offset) != start as i32
                || !ty.is_int()
                || start + width > self.bytes
            {
                return None;
            }
            let mask = u64::MAX >> (64 - 8 * width);
            bits |= (literal(f, value)? & mask) << (8 * start);
            start += width;
            *store = at;
        }
        if start != self.bytes || bits != self.bits {
            return None;
        }
        let (ptr, flags) = target?;
        let ty = match self.bytes {
            2 => I16,
            4 => I32,
            8 => I64,
            _ => return None,
        };
        let flags = d.mem_flags[flags];
        let loc = f.srcloc(self.first);
        let mut pos = FuncCursor::new(f).at_inst(self.first).with_srcloc(loc);
        let value = pos.ins().iconst(ty, bits as i64);
        pos.ins().store(flags, value, ptr, 0);
        for &i in stores.iter() {
            f.layout.remove_inst(i);
        }
        Some(())
    }
}

// Loads introduce a word and a constant shift. Stores introduce at
// most two extensions, a constant shift, an OR and the combined store.
pub(in crate::compiler::native) fn indexed_words(
    f: &mut Function,
    mut room: usize,
) -> (usize, usize, usize) {
    let (mut loads, mut stores, mut growth) = (0, 0, 0);
    let mut block = f.layout.entry_block();
    while let Some(b) = block {
        block = f.layout.next_block(b);
        let mut at = f.layout.first_inst(b);
        while let Some(i) = at {
            at = f.layout.next_inst(i);
            let cost = match f.dfg.insts[i].opcode() {
                Op::Load => 3,
                Op::Store => 6,
                _ => continue,
            };
            if room < cost {
                continue;
            }
            let Some(mut j) = at else { break };
            // Permit only a total field conversion or constant between
            // accesses. Preserve every trap, write and other observation.
            if matches!(
                f.dfg.insts[j].opcode(),
                Op::Uextend | Op::Ireduce | Op::Iconst
            ) {
                let Some(k) = f.layout.next_inst(j) else {
                    break;
                };
                j = k;
            }
            let next = f.layout.next_inst(j);
            if let Some(load) = indexed(f, i, j) {
                at = next;
                if load {
                    loads += 1;
                } else {
                    stores += 1;
                }
                growth += cost;
                room -= cost;
            }
        }
    }
    (loads, stores, growth)
}

impl Pairs {
    pub(in crate::compiler::native) fn finish_words(&mut self, f: &mut Function, measure: bool) {
        let start = measure.then(std::time::Instant::now);
        for word in std::mem::take(&mut self.words) {
            if word.apply(f).is_some() {
                self.packed += 1;
                if measure {
                    self.record_at(word.visit, format_args!("constant-store({})", word.bytes));
                }
            } else {
                self.declined += 1;
                if measure {
                    self.record_at(word.visit, format_args!("stores-changed({})", word.first));
                }
            }
        }
        if let Some(start) = start {
            self.elapsed += start.elapsed().as_nanos();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::ir::{AbiParam, AliasRegionData, TrapCode, types::I8};

    #[test]
    fn keep_indexed_fields_separate_across_observations_and_boundaries() {
        for case in [
            "intact", "budget", "gap", "overlap", "other", "trap", "read", "region", "stride",
        ] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            f.signature.params.resize(2, AbiParam::new(I64));
            let base = f.dfg.append_block_param(b, I64);
            let i = f.dfg.append_block_param(b, I64);
            let region = f.dfg.alias_regions.insert(AliasRegionData {
                user_id: 0,
                description: "fields".into(),
            });
            let plain = MemFlagsData::new();
            let flags = plain.with_alias_region(Some(region));
            let mut c = FuncCursor::new(&mut f).at_bottom(b);
            let step = c.ins().ishl_imm_s(i, if case == "stride" { 4 } else { 3 });
            let row = c.ins().iadd(base, step);
            let low = c.ins().ireduce(I32, i);
            c.ins().store(flags, low, row, 0);
            match case {
                "trap" => {
                    c.ins().trapz(i, TrapCode::unwrap_user(1));
                }
                "read" => {
                    c.ins().load(I32, flags, row, 0);
                }
                _ => {}
            }
            let high = c.ins().iconst(I32, -1);
            let offset = match case {
                "gap" => 8,
                "overlap" => 2,
                _ => 4,
            };
            let ptr = if case == "other" { base } else { row };
            let other = if case == "region" { plain } else { flags };
            c.ins().store(other, high, ptr, offset);
            c.ins().return_(&[]);
            let before = f.display().to_string();
            let room = if case == "budget" { 5 } else { 6 };
            let changed = indexed_words(&mut f, room);
            if case == "intact" {
                assert_eq!(changed, (0, 1, 6));
                assert_eq!(f.display().to_string().matches("store ").count(), 1);
            } else {
                assert_eq!(changed, (0, 0, 0), "{case}");
                assert_eq!(f.display().to_string(), before, "{case}");
            }
        }
    }

    #[test]
    fn combine_only_a_surviving_uninterrupted_write() {
        for case in ["intact", "removed", "gap", "different", "read", "value"] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            f.signature.params.resize(2, AbiParam::new(I64));
            let ptr = f.dfg.append_block_param(b, I64);
            let alt = f.dfg.append_block_param(b, I64);
            let mut c = FuncCursor::new(&mut f).at_bottom(b);
            let flags = MemFlagsData::new();
            let low = c.ins().iconst(I8, 35);
            let first = c.ins().store(flags, low, ptr, 0);
            if case == "read" {
                c.ins().load(I8, flags, ptr, 0);
            }
            let high = c.ins().iconst(I8, if case == "value" { 2 } else { 1 });
            let dest = if case == "different" { alt } else { ptr };
            c.ins()
                .store(flags, high, dest, if case == "gap" { 2 } else { 1 });
            c.ins().return_(&[]);
            if case == "removed" {
                f.layout.remove_inst(first);
            }
            let before = f.display().to_string();
            let word = Word {
                first,
                visit: 2,
                bytes: 2,
                cells: 2,
                bits: 291,
            };
            if case == "intact" {
                word.apply(&mut f).unwrap();
                let code = f.display().to_string();
                assert_eq!(code.matches("store ").count(), 1);
                assert!(code.contains("iconst.i16 291"), "{code}");
            } else {
                assert!(word.apply(&mut f).is_none(), "{case}");
                assert_eq!(before, f.display().to_string());
            }
        }
    }
}
