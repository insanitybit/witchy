//! Match the same bit operations on aligned halves of existing vectors.
//! Work only from SSA operands already evaluated on the scalar path.
//! Array and pointer accesses, calls, checks and control flow stay put.
use super::{
    Data, FuncCursor, Function, I64, I64X2, Inst, InstBuilder, Op, Value, definition, fields,
    literal,
};
use cranelift_codegen::cursor::Cursor;

#[derive(Clone, Copy)]
enum Part {
    Input(Value),
    Constant(u64),
    Invert(usize),
    Logic(Op, usize, usize),
    Shift(Op, usize, u64),
}

// A candidate is one straight-line expression per half. Bound the
// shared tree by both depth and size, including repeated occurrences.
const MAX_PARTS: usize = 24;
struct Plan {
    ops: [Part; MAX_PARTS],
    used: usize,
    charge: usize,
    inputs: usize,
}

impl Plan {
    fn pair(&mut self, f: &Function, a: Value, b: Value, depth: u8) -> Option<usize> {
        let d = &f.dfg;
        if depth == 0
            || self.used == self.ops.len()
            || d.value_type(a) != I64
            || d.value_type(b) != I64
        {
            return None;
        }
        let x = d.insts[definition(f, a)?];
        let y = d.insts[definition(f, b)?];
        if x.opcode() != y.opcode() {
            return None;
        }
        let node = match (x, y) {
            (
                Data::BinaryImm8 {
                    opcode: Op::Extractlane,
                    arg: l,
                    imm: 0,
                },
                Data::BinaryImm8 { arg: r, imm: 1, .. },
            ) if d.value_type(l) == I64X2 && d.resolve_aliases(l) == d.resolve_aliases(r) => {
                // Reassembling a pair of scalar results can extend the
                // lifetime of vector constants across calls. Keep those
                // expressions scalar. Prefer existing vector producers.
                if fields(f, l).is_some() {
                    return None;
                }
                self.inputs += 1;
                Part::Input(d.resolve_aliases(l))
            }
            (
                Data::UnaryImm {
                    opcode: Op::Iconst,
                    imm: l,
                },
                Data::UnaryImm { imm: r, .. },
            ) if l == r => {
                self.charge += 1;
                Part::Constant(l.bits() as u64)
            }
            (
                Data::Unary {
                    opcode: Op::Bnot,
                    arg: l,
                },
                Data::Unary { arg: r, .. },
            ) => {
                self.charge += 1;
                Part::Invert(self.pair(f, l, r, depth - 1)?)
            }
            (
                Data::Binary {
                    opcode: op @ (Op::Band | Op::Bor | Op::Bxor),
                    args: [l, r],
                },
                Data::Binary { args: [s, t], .. },
            ) => {
                self.charge += 1;
                Part::Logic(
                    op,
                    self.pair(f, l, s, depth - 1)?,
                    self.pair(f, r, t, depth - 1)?,
                )
            }
            (
                Data::Binary {
                    opcode: op @ (Op::Ushr | Op::Ishl),
                    args: [l, r],
                },
                Data::Binary { args: [s, t], .. },
            ) => {
                let n = literal(f, r, 1)?;
                if !(1..64).contains(&n) || literal(f, t, 1)? != n {
                    return None;
                }
                self.charge += 2;
                Part::Shift(op, self.pair(f, l, s, depth - 1)?, n)
            }
            _ => return None,
        };
        let index = self.used;
        *self.ops.get_mut(index)? = node;
        self.used += 1;
        Some(index)
    }

    fn emit(&self, f: &mut Function, i: Inst) {
        let old = f.dfg.first_result(i);
        let mut out = [old; MAX_PARTS];
        let mut c = FuncCursor::new(f).at_inst(i);
        for (j, part) in self.ops[..self.used].iter().copied().enumerate() {
            out[j] = match part {
                Part::Input(v) => v,
                Part::Constant(m) => {
                    let data = c
                        .func
                        .dfg
                        .constants
                        .insert(m.to_le_bytes().into_iter().cycle().take(16).collect());
                    c.ins().vconst(I64X2, data)
                }
                Part::Invert(x) => c.ins().bnot(out[x]),
                Part::Logic(Op::Bor, x, y) => c.ins().bor(out[x], out[y]),
                Part::Logic(Op::Band, x, y) => c.ins().band(out[x], out[y]),
                Part::Logic(Op::Bxor, x, y) => c.ins().bxor(out[x], out[y]),
                Part::Shift(Op::Ushr, x, n) => c.ins().ushr_imm_u(out[x], n as i64),
                Part::Shift(Op::Ishl, x, n) => c.ins().ishl_imm_u(out[x], n as i64),
                _ => unreachable!("only independent word operations are packed"),
            };
        }
        f.dfg.clear_results(i);
        f.dfg.change_to_alias(old, out[self.used - 1]);
        f.layout.remove_inst(i);
    }
}

pub(super) fn pack(f: &mut Function, i: Inst, growth: usize) -> Option<usize> {
    let d = &f.dfg;
    if d.insts[i].opcode() != Op::Insertlane || d.value_type(d.first_result(i)) != I64X2 {
        return None;
    }
    let [a, b] = fields(f, d.first_result(i))?;
    if !matches!(
        d.insts[definition(f, a)?].opcode(),
        Op::Bor | Op::Bxor | Op::Band | Op::Bnot | Op::Ushr | Op::Ishl
    ) {
        return None;
    }
    let mut plan = Plan {
        ops: [Part::Constant(0); MAX_PARTS],
        used: 0,
        charge: 0,
        inputs: 0,
    };
    plan.pair(f, a, b, 7)?;
    if plan.inputs == 0 || plan.charge > growth {
        return None;
    }
    plan.emit(f, i);
    Some(plan.charge)
}
