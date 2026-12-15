//! A one-bit state propagated through an arbitrary number of limbs.
//! Only the unrolled prefix has the proven single entry. Any other
//! predecessor of the scalar loop still runs the original arithmetic.
use super::super::carry;
use super::{Data, Function, Inst, Op, Plan, Value, ValueDef, constant};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{InstBuilder, condcodes::IntCC, types::I64},
};

pub(super) struct Chain {
    pub result: Inst,
    pub flag: Inst,
    x: Value,
    y: Value,
    pub add: bool,
    incoming: Value,
}

fn definition(f: &Function, v: Value) -> Option<Inst> {
    let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(v)) else {
        return None;
    };
    Some(i)
}

fn equal(f: &Function, predicate: Value) -> Option<[Value; 2]> {
    let d = &f.dfg;
    let mut inst = definition(f, predicate)?;
    if let Data::Unary {
        opcode: Op::Uextend,
        arg,
    } = d.insts[inst]
    {
        inst = definition(f, arg)?;
    }
    let Data::IntCompare {
        opcode: Op::Icmp,
        cond: IntCC::Equal,
        args,
    } = d.insts[inst]
    else {
        return None;
    };
    Some(args.map(|v| d.resolve_aliases(v)))
}

impl Chain {
    pub fn find(f: &Function, p: &Plan) -> Option<Self> {
        let d = &f.dfg;
        let store = p
            .body
            .iter()
            .copied()
            .find(|&i| d.insts[i].opcode() == Op::Store)?;
        let result = definition(f, d.inst_args(store)[0])?;
        if !p.body.contains(&result) {
            return None;
        }
        let Data::Binary {
            opcode: op @ (Op::Iadd | Op::Isub),
            args,
        } = d.insts[result]
        else {
            return None;
        };
        let add = op == Op::Iadd;
        let [mut low, mut incoming] = args.map(|v| d.resolve_aliases(v));
        let header = d.block_params(p.test);
        if add && header.contains(&low) {
            std::mem::swap(&mut low, &mut incoming);
        }
        let k = header.iter().position(|&v| v == incoming)?;
        if !constant(f, p.initial[k], 0) && !constant(f, p.initial[k], 1) {
            return None;
        }
        let partial = definition(f, low)?;
        let Data::Binary { opcode, args } = d.insts[partial] else {
            return None;
        };
        if opcode != op {
            return None;
        }
        let [x, y] = args.map(|v| d.resolve_aliases(v));
        let flag = definition(f, p.back[k])?;
        let Data::Ternary {
            opcode: Op::Select,
            args: [cond, keep, fresh],
        } = d.insts[flag]
        else {
            return None;
        };
        if !p.body.contains(&flag) || d.resolve_aliases(keep) != incoming {
            return None;
        }
        // The induction hypothesis is necessary. For incoming > 1 the
        // word and its propagated flag need not describe a single carry.
        let [a, b] = equal(f, cond)?;
        let (lt, rt) = carry::comparison(f, fresh)?;
        if add {
            // With an all-ones partial sum there was no carry from x+y.
            // Only that sum can overflow on adding an incoming one.
            if lt != low
                || (rt != x && rt != y)
                || !(a == low && constant(f, b, -1) || b == low && constant(f, a, -1))
            {
                return None;
            }
        } else if (lt, rt) != (x, y)
            || !((a, b) == (x, y)
                || (a, b) == (y, x)
                || a == low && constant(f, b, 0)
                || b == low && constant(f, a, 0))
        {
            return None;
        }
        Some(Self {
            result,
            flag,
            x,
            y,
            incoming,
            add,
        })
    }

    // Emitting at the first use keeps all input loads in place,
    // even if the flag itself was selected before the low result.
    pub fn replaces(&self, inst: Inst) -> bool {
        inst == self.result || inst == self.flag
    }

    pub fn emit(
        &self,
        f: &mut Function,
        block: cranelift_codegen::ir::Block,
        map: &[(Value, Value)],
    ) -> (Value, Value) {
        let lookup = |v| map.iter().rev().find(|p| p.0 == v).map_or(v, |p| p.1);
        let loc = f.srcloc(self.result);
        let mut c = FuncCursor::new(f).at_bottom(block).with_srcloc(loc);
        // Put the actual operands in the high halves. The low halves
        // produce exactly the input carry (MAX + bit) or borrow (0 - bit).
        let seed = c.ins().iconst(I64, if self.add { -1 } else { 0 });
        let left = c.ins().iconcat(seed, lookup(self.x));
        let right = c.ins().iconcat(lookup(self.incoming), lookup(self.y));
        let (wide, carry) = if self.add {
            c.ins().uadd_overflow(left, right)
        } else {
            c.ins().usub_overflow(left, right)
        };
        let (_, hi) = c.ins().isplit(wide);
        (hi, c.ins().uextend(I64, carry))
    }
}
