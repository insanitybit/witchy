//! Price a call whose cheap path depends on several argument facts.
//! Keep all argument evaluation, effects and trap sites. The only edits
//! are branch selections proved for this particular caller.
use super::{Data, I64, Op, Value, Work, ir, literal};
use crate::compiler::native::scalar;

impl Work {
    pub(super) fn residual_body(
        &mut self,
        caller: &ir::Function,
        args: &[Value],
        body: &ir::Function,
        limit: usize,
    ) -> Option<(ir::Function, usize)> {
        let d = &body.dfg;
        let entry = body.layout.entry_block()?;
        let cost = d.num_insts() + d.num_values();
        if d.num_insts() > 128
            || d.num_values() > 256
            || d.num_blocks() > 64
            || self.visits + cost > self.budget
            || !body.global_values.is_empty()
        {
            return None;
        }
        let actual = |v| {
            let v = caller.dfg.resolve_aliases(v);
            literal(&caller.dfg, v).or_else(|| self.known.get(&v).copied())
        };
        let params = d.block_params(entry);
        if params.len() != args.len() || !args.iter().any(|&v| actual(v).is_some()) {
            return None;
        }
        self.visits += cost;
        let index = |v: Value| v.as_u32() as usize;
        let mut facts = vec![None; d.num_values()];
        for (&v, &a) in params.iter().zip(args) {
            if d.value_type(v) == I64 {
                facts[index(v)] = actual(a);
            }
        }

        // Never learn a block parameter from a single predecessor.
        // Every known value is a function solely of entry constants.
        // Encountering a definition out of order just loses that fact.
        let mut todo = vec![entry];
        let mut seen = 0u64;
        let mut choices = Vec::new();
        let mut remaining = 0;
        while let Some(block) = todo.pop() {
            let bit = 1u64.checked_shl(block.as_u32())?;
            if seen & bit != 0 {
                continue;
            }
            seen |= bit;
            for i in body.layout.block_insts(block) {
                remaining += 1;
                if remaining > limit {
                    return None;
                }
                let inst = d.insts[i];
                if let Data::Brif { arg, blocks, .. } = inst
                    && let Some(n) = facts[index(d.resolve_aliases(arg))]
                {
                    let edge = blocks[usize::from(n == 0)];
                    choices.push((i, edge));
                    todo.push(edge.block(&d.value_lists));
                    continue;
                }
                let targets = inst.branch_destination(&d.jump_tables, &d.exception_tables);
                if targets.len() > 2 {
                    return None;
                }
                todo.extend(targets.iter().map(|e| e.block(&d.value_lists)));
                scalar::preview(body, i, &mut facts);
            }
        }
        if choices.is_empty() || 2 * remaining > d.num_insts() {
            return None;
        }
        let mut copy = body.clone();
        for (term, destination) in choices {
            copy.dfg.insts[term] = Data::Jump {
                opcode: Op::Jump,
                destination,
            };
        }
        Some((copy, remaining))
    }
}
