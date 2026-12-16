//! A short slice with a likely length can be copied inline. The caller
//! guards both the actual byte count and the remaining window capacity.
use super::*;
use ir::Value;

impl Prefix {
    pub(super) fn new(f: &Function, ptr: Value, count: Value) -> Option<Self> {
        Some(Self {
            ptr,
            count,
            size: likely_size(f, count)?,
        })
    }

    pub(super) fn copy(&self, c: &mut FuncCursor, first: Value) {
        let mem = MemFlagsData::new();
        let data = core::mem::offset_of!(Window, data) as i32;
        // Copy exactly the live slice. The final load and store can
        // overlap their predecessors. No byte of padding is accessed.
        let ty = match self.size {
            1 => I8,
            2..=3 => I16,
            4..=7 => I32,
            8..=15 => I64,
            _ => I8X16,
        };
        let step = ty.bytes() as i32;
        let mut offset = 0;
        loop {
            let word = c.ins().load(ty, mem, self.ptr, offset);
            c.ins().store(mem, word, first, data + offset);
            if offset + step == self.size {
                break;
            }
            offset = (offset + step).min(self.size - step);
        }
    }
}

// Prefer the small literal case in a bounded chunk or a fixed-size
// slice. This is only a hint. The actual length must match at runtime.
fn likely_size(f: &Function, value: Value) -> Option<i32> {
    let d = &f.dfg;
    let instruction = |v| {
        let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else {
            return None;
        };
        Some(d.insts[i])
    };
    let constant = |v| {
        let Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } = instruction(v)?
        else {
            return None;
        };
        Some(imm.bits())
    };
    // part(start, start + n) is lowered as (start + n) - start.
    let small = |n: i64| (1..=128).contains(&n).then_some(n as i32);
    let mut n = value;
    if let Data::Binary {
        opcode: Op::Isub,
        args: [end, start],
    } = instruction(n)?
    {
        match instruction(end)? {
            Data::Binary {
                opcode: Op::Iadd | Op::UaddOverflow,
                args: [a, b],
            } => {
                n = if d.resolve_aliases(start) == d.resolve_aliases(a) {
                    b
                } else if d.resolve_aliases(start) == d.resolve_aliases(b) {
                    a
                } else {
                    return None;
                };
            }
            Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } => {
                return small(imm.bits().checked_sub(constant(start)?)?);
            }
            _ => return None,
        }
    }
    match instruction(n)? {
        Data::Ternary {
            opcode: Op::Select,
            args: [_, a, b],
        }
        | Data::Binary {
            opcode: Op::Umin,
            args: [a, b],
        } => constant(a)
            .and_then(small)
            .or_else(|| constant(b).and_then(small)),
        _ => small(constant(n)?),
    }
}
