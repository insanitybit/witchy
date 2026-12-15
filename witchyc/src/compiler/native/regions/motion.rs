//! Reuse a plain loan across a loop, or supply just the missing edge of
//! a partially redundant computation. Never split an edge, move a call,
//! assume a guard, or speculate a possibly failing access.
use super::{
    Data, Field, FieldJoin, Flow, Function, Inst, Op, Regions, Root, Value, ValueDef, clobber,
    crowded_call, place,
};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{Block, InstBuilder},
    loop_analysis::{Loop, LoopAnalysis},
};

#[derive(Default)]
pub(in crate::compiler::native) struct Counts {
    pub hoisted: usize,
    pub loads: usize,
    pub arithmetic: usize,
}

struct Context<'a> {
    flow: &'a Flow,
    regions: &'a Regions,
    roots: &'a [(Value, Root)],
    fuel: usize,
}

fn replace(f: &mut Function, i: Inst, value: Value) {
    let old = f.dfg.first_result(i);
    f.dfg.clear_results(i);
    f.dfg.change_to_alias(old, value);
    f.layout.remove_inst(i);
}

// The only new memory operation allowed is an ordinary scalar load
// within a live direct loan. Do not reconstruct the address from the
// pointer expression inside a loop or from a predecessor's local value.
fn emit(f: &mut Function, at: Inst, field: Field) -> Value {
    let entry = f.layout.entry_block().unwrap();
    let base = f.dfg.block_params(entry)[field.root.trailing_zeros() as usize];
    let flags = f.dfg.mem_flags[field.flags.unwrap()];
    FuncCursor::new(f)
        .at_inst(at)
        .ins()
        .load(field.ty, flags, base, field.start as i32)
}

impl Context<'_> {
    fn visit(&mut self) -> Option<()> {
        self.fuel = self.fuel.checked_sub(1)?;
        Some(())
    }

    fn access(&self, f: &Function, i: Inst) -> Option<(Field, Value)> {
        let d = &f.dfg;
        let (ptr, offset, flags, v, write) = match d.insts[i] {
            Data::Load {
                opcode: Op::Load,
                arg,
                offset,
                flags,
            } => (arg, offset, flags, d.first_result(i), false),
            Data::Store {
                opcode: Op::Store,
                args: [v, arg],
                offset,
                flags,
            } => (arg, offset, flags, v, true),
            _ => return None,
        };
        let at = place(f, self.flow, self.roots, ptr, write)?;
        let field = Field::new(at, offset.into(), d.value_type(v), flags)?;
        (field.ty.bytes() <= 8 && field.within_loan(f, self.roots)).then_some((field, v))
    }

    fn preserves(&mut self, f: &Function, i: Inst, field: Field) -> bool {
        let op = f.dfg.insts[i].opcode();
        if !clobber(op) {
            return true;
        }
        if op == Op::Store {
            return self
                .access(f, i)
                .is_some_and(|(other, _)| !field.overlaps(other));
        }
        self.regions
            .effects(f, self.flow, self.roots, i)
            .is_some_and(|writes| !writes.clobbers(field))
            && (!op.is_call() || !crowded_call(f, i, &mut self.fuel))
    }

    fn hoist(
        &mut self,
        f: &mut Function,
        loops: &LoopAnalysis,
        lp: Loop,
        stats: &mut Counts,
    ) -> Option<()> {
        let header = loops.loop_header(lp);
        let mut jump = None;
        for edge in self.flow.cfg.pred_iter(header) {
            self.visit()?;
            if !loops.is_in_loop(edge.block, lp)
                && (jump.replace(edge.inst).is_some()
                    || f.dfg.insts[edge.inst].opcode() != Op::Jump
                    || !self.flow.domtree.block_dominates(edge.block, header))
            {
                return None;
            }
        }
        let at = jump?;
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        // Check every block of the natural loop, including nested loops
        // and all latches. Reject side entrances and unknown effects.
        for block in f.layout.blocks() {
            self.visit()?;
            if !loops.is_in_loop(block, lp) {
                continue;
            }
            if !self.flow.domtree.block_dominates(header, block) {
                return None;
            }
            if block != header {
                for pred in self.flow.cfg.pred_iter(block) {
                    self.visit()?;
                    if !loops.is_in_loop(pred.block, lp) {
                        return None;
                    }
                }
            }
            for i in f.layout.block_insts(block) {
                self.visit()?;
                let op = f.dfg.insts[i].opcode();
                if clobber(op) {
                    if writes.len() == 16 {
                        return None;
                    }
                    writes.push(i);
                } else if op == Op::Load
                    && reads.len() < 8
                    && let Some((field, _)) = self.access(f, i)
                {
                    reads.push((i, field));
                }
            }
        }
        let mut available = Vec::new();
        for (i, field) in reads {
            if let Some(&(_, v)) = available.iter().find(|(other, _)| *other == field) {
                replace(f, i, v);
                stats.hoisted += 1;
            } else if available.len() < 2
                && writes
                    .iter()
                    .all(|&w| self.visit().is_some() && self.preserves(f, w, field))
            {
                let v = emit(f, at, field);
                replace(f, i, v);
                stats.hoisted += 1;
                available.push((field, v));
            }
        }
        Some(())
    }

    // Translate only actual block arguments or already dominating SSA
    // definitions. Nothing that produces an operand is duplicated.
    fn incoming(&self, f: &Function, block: Block, jump: Inst, value: Value) -> Option<Value> {
        let d = &f.dfg;
        let value = d.resolve_aliases(value);
        let owner = match d.value_def(value) {
            ValueDef::Param(b, n) if b == block => {
                let Data::Jump { destination, .. } = d.insts[jump] else {
                    return None;
                };
                let arg = destination.args(&d.value_lists).nth(n)?.as_value()?;
                return Some(d.resolve_aliases(arg));
            }
            ValueDef::Param(b, _) => b,
            ValueDef::Result(i, _) => f.layout.inst_block(i)?,
            _ => return None,
        };
        (owner != block
            && self
                .flow
                .domtree
                .block_dominates(owner, f.layout.inst_block(jump)?))
        .then_some(value)
    }

    fn partial(
        &mut self,
        f: &mut Function,
        block: Block,
        inst: Inst,
        jumps: [Inst; 2],
        stats: &mut Counts,
    ) -> Option<()> {
        let d = &f.dfg;
        let op = d.insts[inst].opcode();
        let mut args = [[None; 2]; 2];
        let mut inputs = [None; 2];
        let field = match d.insts[inst] {
            Data::Load {
                opcode: Op::Load, ..
            } if !self.roots.is_empty() => {
                let (field, _) = self.access(f, inst)?;
                for i in f.layout.block_insts(block).take_while(|&i| i != inst) {
                    self.visit()?;
                    if !self.preserves(f, i, field) {
                        return None;
                    }
                }
                Some(field)
            }
            Data::Binary {
                opcode: Op::Imul | Op::Fmul | Op::Fadd | Op::Fsub | Op::Bxor,
                args: pair,
            } if d.value_type(d.first_result(inst)).bytes() <= 8 => {
                for (k, jump) in jumps.into_iter().enumerate() {
                    for (slot, v) in pair.into_iter().enumerate() {
                        args[k][slot] = Some(self.incoming(f, block, jump, v)?);
                    }
                }
                None
            }
            _ => return None,
        };
        for (k, jump) in jumps.into_iter().enumerate() {
            let mut cursor = jump;
            for _ in 0..24 {
                self.visit()?;
                let Some(i) = f.layout.prev_inst(cursor) else {
                    break;
                };
                cursor = i;
                if let Some(field) = field {
                    if let Some((other, v)) = self.access(f, i)
                        && field == other
                    {
                        inputs[k] = Some(v);
                        break;
                    }
                    if !self.preserves(f, i, field) {
                        break;
                    }
                } else if let Data::Binary { opcode, args: pair } = d.insts[i]
                    && op == opcode
                    && args[k] == pair.map(|v| Some(d.resolve_aliases(v)))
                {
                    inputs[k] = Some(d.first_result(i));
                    break;
                }
            }
        }
        if inputs == [None, None] {
            return None;
        }
        // Each predecessor has a single, unconditional successor. New
        // work on a missing edge simply replaces the original evaluation.
        let inputs = jumps
            .into_iter()
            .enumerate()
            .map(|(k, j)| {
                let v = inputs[k].unwrap_or_else(|| {
                    if let Some(field) = field {
                        return emit(f, j, field);
                    }
                    let copy = f.dfg.clone_inst(inst);
                    f.dfg
                        .inst_args_mut(copy)
                        .copy_from_slice(&args[k].map(Option::unwrap));
                    f.layout.insert_inst(copy, j);
                    f.dfg.first_result(copy)
                });
                (j, v)
            })
            .collect();
        let value = FieldJoin {
            block,
            load: inst,
            inputs,
        }
        .apply(f);
        replace(f, inst, value);
        if field.is_some() {
            stats.loads += 1
        } else {
            stats.arithmetic += 1
        }
        Some(())
    }

    fn join(&mut self, f: &mut Function, block: Block, stats: &mut Counts) -> Option<()> {
        let mut pred = self.flow.cfg.pred_iter(block);
        let edges = [pred.next()?, pred.next()?];
        if pred.next().is_some()
            || edges.iter().any(|p| {
                !self.flow.domtree.is_reachable(p.block)
                    || self.flow.domtree.block_dominates(block, p.block)
                    || f.dfg.insts[p.inst].opcode() != Op::Jump
            })
        {
            return None;
        }
        let jumps = edges.map(|p| p.inst);
        let mut cursor = f.layout.first_inst(block);
        let mut edits = 0;
        for _ in 0..12 {
            let Some(i) = cursor else { break };
            self.visit()?;
            cursor = f.layout.next_inst(i);
            if f.dfg.block_params(block).len() >= 10 {
                break;
            }
            if self.partial(f, block, i, jumps, stats).is_some() {
                edits += 1;
                if edits == 2 {
                    break;
                }
            }
        }
        Some(())
    }
}

pub(in crate::compiler::native) fn run(
    f: &mut Function,
    flow: &Flow,
    roots: &[(Value, Root)],
    regions: &Regions,
    remaining: &mut usize,
    lift: bool,
    pre: bool,
    stats: &mut Counts,
) -> &'static str {
    let n = f.dfg.num_insts();
    if n < 7 || n > 768 || roots.len() > 16 || f.layout.blocks().nth(2).is_none() {
        return "shape";
    }
    if n > *remaining {
        return "budget";
    }
    let limit = (*remaining).min(4096);
    let mut ctx = Context {
        flow,
        regions,
        roots,
        fuel: limit - n,
    };
    if lift
        && roots
            .iter()
            .any(|(_, r)| r.bytes > 0 && r.owners.is_empty())
        && f.layout.blocks().any(|b| {
            flow.cfg
                .pred_iter(b)
                .any(|p| flow.domtree.block_dominates(b, p.block))
        })
    {
        let mut loops = LoopAnalysis::new();
        loops.compute(f, &flow.cfg, &flow.domtree);
        for lp in loops.loops().take(12) {
            if ctx.fuel == 0 || stats.hoisted >= 6 {
                break;
            }
            ctx.hoist(f, &loops, lp, stats);
        }
    }
    if pre {
        let mut cursor = f.layout.entry_block();
        while let Some(block) = cursor {
            if ctx.visit().is_none() || stats.loads + stats.arithmetic >= 6 {
                break;
            }
            cursor = f.layout.next_block(block);
            ctx.join(f, block, stats);
        }
    }
    *remaining -= limit - ctx.fuel;
    if stats.hoisted + stats.loads + stats.arithmetic > 0 {
        "applied"
    } else if ctx.fuel == 0 {
        "budget"
    } else {
        "no-match"
    }
}
