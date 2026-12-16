//! Eliminate a partially redundant read after a conditional update.
//! In a diamond with an early exit, the common load belongs on the
//! successful update edge alone. Never run that load on a failing edge.
use super::{Block, Data, FieldJoin, Function, Inst, Op, Value, clobber};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    flowgraph::ControlFlowGraph,
    ir::InstBuilder,
};

struct Plan {
    blocks: [Block; 4],
    jump: Inst,
    branch: Inst,
    side: usize,
    read: Inst,
    cached: Value,
}

fn parent(cfg: &ControlFlowGraph, b: Block) -> Option<Block> {
    let mut pred = cfg.pred_iter(b);
    let first = pred.next()?;
    pred.next().is_none().then_some(first.block)
}

fn plan(f: &Function, cfg: &ControlFlowGraph, join: Block, read: Inst) -> Option<Plan> {
    let d = &f.dfg;
    let mut edges = cfg.pred_iter(join);
    let (mut fast, mut slow) = (edges.next()?, edges.next()?);
    if edges.next().is_some() || d.block_params(join).len() > 8 {
        return None;
    }
    if d.insts[fast.inst].opcode() != Op::Jump {
        std::mem::swap(&mut fast, &mut slow);
    }
    if d.insts[fast.inst].opcode() != Op::Jump
        || f.layout.first_inst(fast.block)? != fast.inst
        || fast.block == slow.block
        || join == fast.block
        || join == slow.block
    {
        return None;
    }
    let guard = parent(cfg, fast.block)?;
    if guard == join
        || guard == slow.block
        || parent(cfg, slow.block)? != guard
        || d.insts[f.layout.last_inst(guard)?].opcode() != Op::Brif
    {
        return None;
    }
    let Data::Brif { blocks, .. } = d.insts[slow.inst] else {
        return None;
    };
    let [a, b] = blocks.map(|call| call.block(&d.value_lists) == join);
    if a == b {
        return None;
    }
    // This is the first instruction in the join. The fast edge is a
    // jump alone, so it suffices to check the tail of the common guard.
    let Data::Load {
        opcode: Op::Load,
        arg,
        offset,
        flags,
    } = d.insts[read]
    else {
        return None;
    };
    let addr = d.resolve_aliases(arg);
    let ty = d.value_type(d.first_result(read));
    if ty.bytes() > 8 {
        return None;
    }
    let mut cursor = f.layout.last_inst(guard)?;
    for _ in 0..12 {
        cursor = f.layout.prev_inst(cursor)?;
        let data = &d.insts[cursor];
        if clobber(data.opcode()) {
            return None;
        }
        if let Data::Load {
            opcode: Op::Load,
            arg,
            offset: delta,
            flags: mode,
        } = *data
            && flags == mode
            && offset == delta
            && d.resolve_aliases(arg) == addr
            && d.value_type(d.first_result(cursor)) == ty
        {
            return Some(Plan {
                blocks: [guard, fast.block, slow.block, join],
                jump: fast.inst,
                branch: slow.inst,
                side: usize::from(b),
                read,
                cached: d.first_result(cursor),
            });
        }
    }
    None
}

impl Plan {
    fn apply(self, f: &mut Function) {
        let join = self.blocks[3];
        let split = f.dfg.make_block();
        f.layout.insert_block(split, join);
        let copy = f.dfg.clone_inst(self.read);
        f.set_srcloc(copy, f.srcloc(self.read));
        f.layout.append_inst(copy, split);
        let edge = f.dfg.block_call(split, &[]);
        let Data::Brif { blocks, .. } = &mut f.dfg.insts[self.branch] else {
            unreachable!()
        };
        let old = std::mem::replace(&mut blocks[self.side], edge);
        let args: Vec<_> = old.args(&f.dfg.value_lists).collect();
        let j = FuncCursor::new(f).at_bottom(split).ins().jump(join, &args);
        let carried = FieldJoin {
            block: join,
            load: self.read,
            inputs: vec![(self.jump, self.cached), (j, f.dfg.first_result(copy))],
        }
        .apply(f);
        let old = f.dfg.first_result(self.read);
        f.dfg.clear_results(self.read);
        f.dfg.change_to_alias(old, carried);
        f.layout.remove_inst(self.read);
    }
}

pub(in crate::compiler::native) fn run(
    f: &mut Function,
    fuel: &mut usize,
    growth: &mut usize,
) -> usize {
    let n = f.dfg.num_insts();
    if !(12..=768).contains(&n) || n * 2 > *fuel || *growth == 0 || f.dfg.ext_funcs.is_empty() {
        return 0;
    }
    *fuel -= n;
    let mut plans = Vec::new();
    let mut graph = None;
    for b in f.layout.blocks() {
        let Some(read) = f.layout.first_inst(b) else {
            continue;
        };
        if f.dfg.insts[read].opcode() != Op::Load {
            continue;
        }
        if graph.is_none() {
            *fuel -= n;
            graph = Some(ControlFlowGraph::with_function(f));
        }
        if *fuel < 16 {
            break;
        }
        *fuel -= 16;
        if let Some(p) = plan(f, graph.as_ref().unwrap(), b, read)
            && plans
                .iter()
                .all(|other: &Plan| !p.blocks.iter().any(|b| other.blocks.contains(b)))
        {
            plans.push(p);
            if plans.len() == (*growth).min(4) {
                break;
            }
        }
    }
    // Do not consult a stale graph after the first split.
    let count = plans.len();
    for p in plans {
        p.apply(f);
    }
    *growth -= count;
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::ir::{
        MemFlagsData,
        types::{I8, I64},
    };

    #[test]
    fn only_reuse_the_same_read_on_a_clean_path() {
        for case in [
            "same",
            "write",
            "other",
            "offset",
            "extra-input",
            "fast-write",
            "first-failure",
        ] {
            let mut f = Function::new();
            let [guard, fast, slow, join, fail] = [(); 5].map(|_| f.dfg.make_block());
            for block in [guard, fast, slow, join, fail] {
                f.layout.append_block(block);
            }
            let flag = f.dfg.append_block_param(guard, I8);
            let [a, b] = [(); 2].map(|_| f.dfg.append_block_param(guard, I64));
            let mut c = FuncCursor::new(&mut f).at_bottom(guard);
            let mem = MemFlagsData::new();
            let initial = c.ins().load(I64, mem, a, 0);
            if case == "write" {
                c.ins().store(mem, b, a, 0);
            }
            c.ins().brif(flag, fast, &[], slow, &[]);
            c.goto_bottom(fast);
            if case == "fast-write" {
                c.ins().store(mem, b, a, 0);
            }
            c.ins().jump(join, &[]);
            c.goto_bottom(slow);
            c.ins().store(mem, b, a, 0);
            if case == "first-failure" {
                c.ins().brif(flag, fail, &[], join, &[]);
            } else {
                c.ins().brif(flag, join, &[], fail, &[]);
            }
            c.goto_bottom(fail);
            if case == "extra-input" {
                c.ins().jump(join, &[]);
            } else {
                c.ins().return_(&[initial]);
            }
            c.goto_bottom(join);
            let addr = if case == "other" { b } else { a };
            let read = c
                .ins()
                .load(I64, mem, addr, if case == "offset" { 8 } else { 0 });
            c.ins().return_(&[read]);
            let graph = ControlFlowGraph::with_function(&f);
            let inst = f.layout.first_inst(join).unwrap();
            let edit = plan(&f, &graph, join, inst);
            assert_eq!(
                edit.is_some(),
                matches!(case, "same" | "first-failure"),
                "{case}"
            );
            if let Some(edit) = edit {
                assert_eq!(edit.cached, initial);
                edit.apply(&mut f);
                let graph = ControlFlowGraph::with_function(&f);
                assert_eq!(parent(&graph, fail), Some(slow));
                assert_eq!(f.dfg.block_params(join), &[f.dfg.resolve_aliases(read)]);
                let split = graph
                    .pred_iter(join)
                    .find(|p| p.block != fast)
                    .unwrap()
                    .block;
                assert_eq!(parent(&graph, split), Some(slow));
                assert_eq!(
                    f.dfg.insts[f.layout.first_inst(split).unwrap()].opcode(),
                    Op::Load
                );
            }
        }
    }
}
