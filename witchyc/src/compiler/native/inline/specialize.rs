//! Specialize only an oversized direct helper whose first test becomes
//! constant and whose reachable remainder fits the ordinary inline limit.
//! The original call operands are evaluated before the copied instructions.
use super::{Candidates, ir};
use ir::{InstructionData as Data, Opcode as Op, Value, ValueDef, condcodes::IntCC, types::I64};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::compiler::native) struct Work {
    pub relations: bool,
    pub limit: usize,
    pub budget: usize,
    pub visits: usize,
    pub clones: usize,
    pub growth: usize,
    pub attempts: usize,
    pub elapsed: u128,
    pub measure: bool,
    known: BTreeMap<Value, i64>,
}

fn literal(d: &ir::DataFlowGraph, v: Value) -> Option<i64> {
    let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else {
        return None;
    };
    match d.insts[i] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}

impl Work {
    // Inspect the complete CFG before the inliner starts splitting blocks.
    // A loop parameter may feed itself unchanged. Every other incoming
    // value must be a literal, and all of them must agree.
    pub(in crate::compiler::native) fn prepare(&mut self, c: &Candidates, f: &mut ir::Function) {
        let size = f.dfg.num_insts();
        if size > 512 || size > self.budget || f.dfg.ext_funcs.len() > 32 || !c.selective {
            return;
        }
        if !Candidates::calls(f).any(|id| {
            c.bodies
                .get(&id)
                .is_some_and(|b| b.body.dfg.num_insts() > b.limit)
        }) {
            return;
        }
        let start = self.measure.then(std::time::Instant::now);
        self.visits += size;
        let d = &f.dfg;
        let mut facts = BTreeMap::new();
        let mut calls = Vec::new();
        let mut entry_literals = BTreeMap::new();
        for block in f.layout.blocks() {
            for i in f.layout.block_insts(block) {
                let inst = d.insts[i];
                if Some(block) == f.layout.entry_block() && inst.opcode() == Op::Iconst {
                    let v = d.first_result(i);
                    if d.value_type(v) == I64 {
                        if let Some(n) = literal(d, v) {
                            entry_literals.insert(n, v);
                        }
                    }
                }
                if inst.opcode() == Op::Call && d.inst_args(i).len() <= 16 {
                    calls.push(i);
                }
                let edges = inst.branch_destination(&d.jump_tables, &d.exception_tables);
                if edges.len() > 2 {
                    return;
                }
                for edge in edges {
                    let to = edge.block(&d.value_lists);
                    if Some(to) == f.layout.entry_block() || edge.len(&d.value_lists) > 16 {
                        return;
                    }
                    for (&p, a) in d.block_params(to).iter().zip(edge.args(&d.value_lists)) {
                        if d.value_type(p) != I64 {
                            continue;
                        }
                        let v = a.as_value().map(|v| d.resolve_aliases(v));
                        if v == Some(p) {
                            continue;
                        }
                        let n = v.and_then(|v| literal(d, v));
                        let prev = facts.entry(p).or_insert(n);
                        if *prev != n {
                            *prev = None;
                        }
                    }
                }
            }
        }
        self.known
            .extend(facts.into_iter().filter_map(|(p, n)| Some((p, n?))));
        // Register the wrapper with the literal visible at its calls.
        // Reuse only entry constants, which dominate every reachable call.
        // Never substitute an arbitrary incoming edge's definition at a join.
        for call in calls {
            for index in 0..f.dfg.inst_args(call).len() {
                let actual = f.dfg.resolve_aliases(f.dfg.inst_args(call)[index]);
                if let Some(value) = self.known.get(&actual)
                    && let Some(&entry) = entry_literals.get(value)
                {
                    f.dfg.inst_args_mut(call)[index] = entry;
                }
            }
        }
        if let Some(start) = start {
            self.elapsed += start.elapsed().as_nanos();
        }
    }

    pub(super) fn specialize(
        &mut self,
        caller: &ir::Function,
        args: &[Value],
        body: &ir::Function,
        limit: usize,
    ) -> Option<ir::Function> {
        let cost = body.dfg.num_insts();
        if self.clones >= self.limit || self.visits + cost > self.budget || args.len() > 16 {
            return None;
        }
        self.visits += cost;
        self.attempts += 1;
        let start = self.measure.then(std::time::Instant::now);
        let choice = self.choose(caller, args, body, limit);
        let result = choice.map(|(term, target, remaining)| {
            let mut copy = body.clone();
            copy.dfg.insts[term] = Data::Jump {
                opcode: Op::Jump,
                destination: target,
            };
            self.clones += 1;
            self.growth += remaining;
            copy
        });
        if let Some(start) = start {
            self.elapsed += start.elapsed().as_nanos();
        }
        result
    }

    fn choose(
        &self,
        caller: &ir::Function,
        args: &[Value],
        body: &ir::Function,
        limit: usize,
    ) -> Option<(ir::Inst, ir::BlockCall, usize)> {
        let d = &body.dfg;
        let entry = body.layout.entry_block()?;
        // Follow a bounded straight-line prefix. Only entry arguments and
        // literals are constant here, even if a backedge targets the test.
        // Keep every prefix instruction, including calls and failures.
        let mut block = entry;
        let mut prefix = BTreeSet::new();
        let mut remaining = 0;
        let term = loop {
            if prefix.len() == 8 || !prefix.insert(block) {
                return None;
            }
            remaining += body.layout.block_insts(block).count();
            if remaining > limit {
                return None;
            }
            let inst = body.layout.last_inst(block)?;
            if self.relations && let Data::Jump { destination, .. } = d.insts[inst] {
                block = destination.block(&d.value_lists);
            } else {
                break inst;
            }
        };
        let Data::Brif { arg, blocks, .. } = d.insts[term] else {
            return None;
        };
        let value = |v: Value| {
            let v = d.resolve_aliases(v);
            if d.value_type(v) != I64 {
                return None;
            }
            if let Some(n) = literal(d, v) {
                return Some(n);
            }
            let k = d.block_params(entry).iter().position(|&p| p == v)?;
            let actual = caller.dfg.resolve_aliases(*args.get(k)?);
            literal(&caller.dfg, actual).or_else(|| self.known.get(&actual).copied())
        };
        let mut test = d.resolve_aliases(arg);
        if let ValueDef::Result(i, 0) = d.value_def(test)
            && let Data::Unary {
                opcode: Op::Uextend,
                arg,
                ..
            } = d.insts[i]
        {
            test = d.resolve_aliases(arg);
        }
        let yes = if let Some(n) = value(test) {
            n != 0
        } else {
            let ValueDef::Result(i, 0) = d.value_def(test) else {
                return None;
            };
            let Data::IntCompare {
                opcode: Op::Icmp,
                cond,
                args: [x, y],
            } = d.insts[i]
            else {
                return None;
            };
            if !self.relations && !matches!(cond, IntCC::Equal | IntCC::NotEqual) {
                return None;
            }
            super::super::scalar::compare(cond, 64, value(x)?, value(y)?)?
        };
        let target = blocks[usize::from(!yes)];
        let mut todo = vec![target.block(&d.value_lists)];
        let mut visited = prefix;
        while let Some(b) = todo.pop() {
            if !visited.insert(b) {
                continue;
            }
            remaining += body.layout.block_insts(b).count();
            if remaining > limit {
                return None;
            }
            let exits = d.insts[body.layout.last_inst(b)?]
                .branch_destination(&d.jump_tables, &d.exception_tables);
            if exits.len() > 2 {
                return None;
            }
            todo.extend(exits.iter().map(|e| e.block(&d.value_lists)));
        }
        (remaining <= limit && remaining * 2 <= body.dfg.num_insts())
            .then_some((term, target, remaining))
    }
}
