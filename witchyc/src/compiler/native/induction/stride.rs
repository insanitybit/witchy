//! A wrapping product of a counter and an invariant can itself be an
//! induction variable. Seed it only on entry and update it on the latch.
//! A checked multiplication still has to produce its overflow result.
use super::{Data, Flow, Function, Header, I64, Inst, Op, Value, ValueDef, literal};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::InstBuilder,
};

fn delta(f: &Function, next: Value, index: Value) -> Option<i64> {
    let d = &f.dfg;
    let ValueDef::Result(i, 0) = d.value_def(next) else {
        return None;
    };
    let Data::Binary {
        opcode,
        args: [a, b],
    } = d.insts[i]
    else {
        return None;
    };
    if d.resolve_aliases(a) != index {
        return None;
    }
    let by = literal(f, b)? as i64;
    match opcode {
        Op::Iadd | Op::UaddOverflow => Some(by),
        Op::Isub | Op::UsubOverflow => Some(by.wrapping_neg()),
        _ => None,
    }
}

fn available(f: &Function, flow: &Flow, at: Inst, v: Value) -> Option<()> {
    let block = match f.dfg.value_def(v) {
        ValueDef::Param(b, _) => b,
        ValueDef::Result(i, _) => f.layout.inst_block(i)?,
        _ => return None,
    };
    flow.domtree
        .block_dominates(block, f.layout.inst_block(at)?)
        .then_some(())
}

fn append(f: &mut Function, jump: Inst, v: Value) {
    let d = &mut f.dfg;
    let Data::Jump { destination, .. } = &mut d.insts[jump] else {
        unreachable!()
    };
    destination.append_argument(v, &mut d.value_lists);
}

pub(super) fn reduce(
    f: &mut Function,
    flow: &Flow,
    h: &Header,
    edits: &[(usize, Value)],
    fuel: &mut usize,
) -> Option<Inst> {
    let d = &f.dfg;
    let params = d.block_params(h.block);
    if params.len() > 6
        || h.inputs.len() != 2
        || h.inputs
            .iter()
            .any(|edge| d.insts[edge.inst].opcode() != Op::Jump)
    {
        return None;
    }
    let entry = h.inputs.iter().find(|e| !e.latch)?;
    let latch = h.inputs.iter().find(|e| e.latch)?;
    let block = f.layout.inst_block(latch.inst)?;
    if !flow.domtree.block_dominates(h.block, block) {
        return None;
    }
    // Only price products executed on each complete iteration. Do not
    // lengthen a live range across a call in the update block.
    let mut products = Vec::new();
    for inst in f.layout.block_insts(block) {
        *fuel = fuel.checked_sub(1)?;
        let op = d.insts[inst].opcode();
        if op.is_call() {
            return None;
        }
        if op == Op::Imul && products.len() < 4 && d.value_type(d.first_result(inst)) == I64 {
            products.push(inst);
        }
    }
    for inst in products {
        let Data::Binary { args, .. } = d.insts[inst] else {
            continue;
        };
        let [x, y] = args.map(|v| d.resolve_aliases(v));
        for (i, mut factor) in [(x, y), (y, x)] {
            *fuel = fuel.checked_sub(1)?;
            let ValueDef::Param(owner, slot) = d.value_def(i) else {
                continue;
            };
            if owner != h.block || edits.iter().any(|&(from, _)| from == slot) {
                continue;
            }
            let Some(by) = delta(f, latch.values[slot], i) else {
                continue;
            };
            if by == 0 || by.unsigned_abs() > 16 {
                continue;
            }
            // A forwarded column may still be present until Header::apply.
            if let Some(&(_, seed)) = edits.iter().find(|&&(from, _)| params[from] == factor) {
                factor = d.resolve_aliases(seed);
            }
            let constant = literal(f, factor);
            if constant.is_some_and(|v| v == 0 || v.is_power_of_two())
                || constant.is_none() && available(f, flow, entry.inst, factor).is_none()
            {
                continue;
            }
            let start = entry.values[slot];
            let mut cur = FuncCursor::new(f).at_inst(entry.inst);
            if let Some(n) = constant {
                factor = cur.ins().iconst(I64, n as i64);
            }
            let seed = cur.ins().imul(start, factor);
            let step = if by.abs() == 1 {
                factor
            } else {
                let c = cur.ins().iconst(I64, by.abs());
                cur.ins().imul(factor, c)
            };
            let current = f.dfg.append_block_param(h.block, I64);
            let mut cur = FuncCursor::new(f).at_inst(latch.inst);
            let next = if by > 0 {
                cur.ins().iadd(current, step)
            } else {
                cur.ins().isub(current, step)
            };
            append(f, entry.inst, seed);
            append(f, latch.inst, next);
            let result = f.dfg.first_result(inst);
            f.dfg.clear_results(inst);
            f.dfg.change_to_alias(result, current);
            f.layout.remove_inst(inst);
            return Some(inst);
        }
    }
    None
}
