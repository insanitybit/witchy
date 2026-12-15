//! Form a dense constant store only after private fields have had the
//! opportunity to disappear. The original instruction is a search hint.
//! Re-establish the entire proposed write in the current body.
use super::{Pairs, Word};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Function, InstBuilder, InstructionData as Data, MemFlagsData, Opcode as Op, Value,
        ValueDef,
        types::{I16, I32, I64},
    },
};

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
    use cranelift_codegen::ir::{AbiParam, types::I8};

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
