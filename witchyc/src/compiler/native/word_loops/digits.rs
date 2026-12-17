//! Count fixed-width digits by locating the last set bit removed.
//! Keep the guard (including the zero-trip exit) and the counter's
//! original addition and trap. Only a positive input reaches the body.
use super::super::late_counts::{branch, constant, jump, result};
use super::{Block, Cursor, Data, FuncCursor, Function, I64, Inst, InstBuilder, IntCC, Op, Value};
use cranelift_codegen::{flowgraph::ControlFlowGraph, ir::condcodes::CondCode};

pub(super) const GROWTH: usize = 5;

pub(super) struct Digits {
    word: Value,
    shift: Inst,
    step: i64,
    add: Inst,
    unit: usize,
}

pub(super) fn plan(f: &Function, test: Block, budget: &mut usize) -> Option<Digits> {
    let d = &f.dfg;
    let params = d.block_params(test);
    if !(2..=super::MAX_ARGS).contains(&params.len()) {
        return None;
    }
    let (mut cond, [mut word, mut zero], [yes, no]) = branch(f, test)?;
    if constant(f, word) == Some(0) {
        std::mem::swap(&mut word, &mut zero);
        cond = cond.swap_args();
    }
    if d.value_type(word) != I64 || constant(f, zero) != Some(0) || yes == no {
        return None;
    }
    let body = match cond {
        IntCC::NotEqual | IntCC::UnsignedGreaterThan => yes,
        IntCC::Equal | IntCC::UnsignedLessThanOrEqual => no,
        _ => return None,
    };
    if body == test || !d.block_params(body).is_empty() {
        return None;
    }
    let lane = params.iter().position(|&v| v == word)?;
    let back = jump(f, body, test)?;
    let shift = result(f, back[lane])?;
    let Data::Binary {
        opcode: Op::Ushr | Op::Ishl,
        args: [x, amount],
    } = d.insts[shift]
    else {
        return None;
    };
    let step = constant(f, amount)?;
    if f.layout.inst_block(shift) != Some(body)
        || d.resolve_aliases(x) != word
        || !(1..64).contains(&step)
    {
        return None;
    }
    // All other carried values except a single counter are invariant.
    let mut changed = (0..params.len()).filter(|&i| i != lane && back[i] != params[i]);
    let index = changed.next()?;
    let total = params[index];
    if changed.next().is_some() || d.value_type(total) != I64 {
        return None;
    }
    let add = result(f, back[index])?;
    let Data::Binary {
        opcode: Op::Iadd | Op::UaddOverflow,
        args,
    } = d.insts[add]
    else {
        return None;
    };
    let unit = usize::from(d.resolve_aliases(args[0]) == total);
    if f.layout.inst_block(add) != Some(body)
        || d.resolve_aliases(args[1 - unit]) != total
        || constant(f, args[unit]) != Some(1)
    {
        return None;
    }
    // The only possible failure is overflow of the unit increment.
    // With no intervening effects its first failure is the same site as
    // overflow of one addition by the number of completed shifts.
    let overflow = d.inst_results(add).get(1).copied();
    for block in [test, body] {
        for (n, i) in f.layout.block_insts(block).enumerate() {
            if n >= 16 {
                return None;
            }
            match d.insts[i].opcode() {
                Op::Iconst | Op::Icmp | Op::Uextend | Op::Brif | Op::Jump => (),
                Op::Trapnz if Some(d.resolve_aliases(d.inst_args(i)[0])) == overflow => (),
                _ if i == shift || i == add => (),
                _ => return None,
            }
        }
    }
    // Only build the predecessor list after all the local checks pass.
    // A second entry could bypass the nonzero test.
    *budget = budget.checked_sub(d.num_insts())?;
    if ControlFlowGraph::with_function(f).pred_iter(body).count() != 1 {
        return None;
    }
    Some(Digits {
        word,
        shift,
        step,
        add,
        unit,
    })
}

impl Digits {
    pub(super) fn apply(self, f: &mut Function) -> &'static str {
        let left = f.dfg.insts[self.shift].opcode() == Op::Ishl;
        let src = f.srcloc(self.shift);
        let mut c = FuncCursor::new(f).with_srcloc(src).at_inst(self.add);
        let zeros = if left {
            c.ins().ctz(self.word)
        } else {
            c.ins().clz(self.word)
        };
        // ceil((64 - zeros) / step). Even the rounded numerator fits in 7 bits.
        let top = c.ins().iconst(I64, 63 + self.step);
        let bits = c.ins().isub(top, zeros);
        let count = if self.step == 1 {
            bits
        } else if (self.step as u64).is_power_of_two() {
            let log = c.ins().iconst(I64, i64::from(self.step.trailing_zeros()));
            c.ins().ushr(bits, log)
        } else {
            let step = c.ins().iconst(I64, self.step);
            c.ins().udiv(bits, step)
        };
        f.dfg.inst_args_mut(self.add)[self.unit] = count;
        f.dfg.insts[self.shift] = Data::UnaryImm {
            opcode: Op::Iconst,
            imm: 0.into(),
        };
        if left { "ctz" } else { "clz" }
    }
}
