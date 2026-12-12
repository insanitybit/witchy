//! Thread constant incoming tags through a pure dispatch. Keep the original
//! join for true inputs and move the false inputs to the other arm, carrying
//! the same arguments. An arm must dominate every use we remap.
use cranelift_codegen::{
    dominator_tree::DominatorTree,
    flowgraph::ControlFlowGraph,
    ir::{self, InstructionData as Data, Opcode as Op, ValueDef, condcodes::IntCC},
};
use std::collections::BTreeMap;

fn constant(f: &ir::Function, v: ir::Value) -> Option<i64> {
    let ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(v)) else {
        return None;
    };
    match f.dfg.insts[i] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}

fn thread(
    f: &mut ir::Function,
    b: ir::Block,
    cfg: &ControlFlowGraph,
    dom: &DominatorTree,
) -> Option<()> {
    let d = &f.dfg;
    let params = d.block_params(b);
    if params.is_empty() || params.len() > 8 || !dom.is_reachable(b) {
        return None;
    }
    let term = f.layout.last_inst(b)?;
    let Data::Brif {
        arg,
        blocks: [yes, no],
        ..
    } = d.insts[term]
    else {
        return None;
    };
    let [t, u] = [yes, no].map(|c| c.block(&d.value_lists));
    if t == u
        || t == b
        || u == b
        || no.len(&d.value_lists) != 0
        || [t, u]
            .iter()
            .any(|&arm| cfg.pred_iter(arm).count() != 1 || !dom.block_dominates(b, arm))
    {
        return None;
    }
    let start = f.layout.first_inst(b)?;
    let first = if d.insts[start].opcode() == Op::Iconst {
        f.layout.next_inst(start)?
    } else {
        start
    };
    let condition = d.resolve_aliases(arg);
    let (tag, literal, equal) = if first == term {
        (condition, 0, false)
    } else {
        if f.layout.next_inst(first) != Some(term) || d.inst_results(first) != [condition] {
            return None;
        }
        let Data::IntCompare {
            opcode: Op::Icmp,
            cond,
            args: [x, y],
        } = d.insts[first]
        else {
            return None;
        };
        let eq = match cond {
            IntCC::Equal => true,
            IntCC::NotEqual => false,
            _ => return None,
        };
        if let Some(n) = constant(f, y) {
            (d.resolve_aliases(x), n, eq)
        } else {
            (d.resolve_aliases(y), constant(f, x)?, eq)
        }
    };
    if d.value_type(tag) != ir::types::I64 {
        return None;
    }
    let position = params.iter().position(|&p| p == tag)?;
    let mut redirect = Vec::new();
    let mut kept = false;
    for pred in cfg.pred_iter(b) {
        let Data::Jump { destination, .. } = d.insts[pred.inst] else {
            return None;
        };
        let v = destination.args(&d.value_lists).nth(position)?.as_value()?;
        if (constant(f, v)? == literal) == equal {
            kept = true;
        } else {
            redirect.push(pred.inst);
        }
    }
    if !kept || redirect.is_empty() {
        return None;
    }
    // A use after reconvergence would need a new phi. Reject the entire
    // rewrite there, even for a parameter that looks like a constant.
    let mut rewrite = Vec::new();
    let mut names = BTreeMap::new();
    for block in f.layout.blocks() {
        if block == b {
            continue;
        }
        for i in f.layout.block_insts(block) {
            let mut change = false;
            for v in d.inst_values(i) {
                let source = d.resolve_aliases(v);
                if (first != term && source == condition)
                    || (start != first && source == d.first_result(start))
                {
                    return None;
                }
                if let Some(k) = params.iter().position(|&p| p == source) {
                    if !dom.is_reachable(block) {
                        return None;
                    }
                    if dom.block_dominates(u, block) {
                        names.insert(v, k);
                        change = true;
                    } else if !dom.block_dominates(t, block) {
                        return None;
                    }
                }
            }
            if change {
                rewrite.push(i);
            }
        }
    }
    let types: Vec<_> = params.iter().map(|&p| d.value_type(p)).collect();
    let d = &mut f.stencil.dfg;
    let new: Vec<_> = types
        .into_iter()
        .map(|ty| d.append_block_param(u, ty))
        .collect();
    for i in rewrite {
        d.map_inst_values(i, |v| names.get(&v).map_or(v, |&k| new[k]));
    }
    for i in redirect {
        let Data::Jump { destination, .. } = &mut d.insts[i] else {
            unreachable!()
        };
        destination.set_block(u, &mut d.value_lists);
    }
    d.insts[term] = Data::Jump {
        opcode: Op::Jump,
        destination: yes,
    };
    Some(())
}

pub(super) fn run(f: &mut ir::Function, budget: &mut usize) -> (usize, usize) {
    let size = f.dfg.num_insts();
    if size > 2048 || size < 5 || *budget < size {
        return (0, 0);
    }
    let mut spent = 0;
    let mut changed = 0;
    for _ in 0..4 {
        if *budget < size {
            break;
        }
        *budget -= size;
        spent += size;
        let mut sites = Vec::new();
        for b in f.layout.blocks() {
            if f.dfg.block_params(b).is_empty() {
                continue;
            }
            let Some(i) = f.layout.last_inst(b) else {
                continue;
            };
            if f.dfg.insts[i].opcode() == Op::Brif && f.layout.block_insts(b).take(4).count() <= 3 {
                sites.push(b);
            }
        }
        if sites.is_empty() {
            break;
        }
        let cfg = ControlFlowGraph::with_function(f);
        let dom = DominatorTree::with_function(f, &cfg);
        let mut applied = false;
        for b in sites.into_iter().take(16) {
            if *budget < size {
                break;
            }
            *budget -= size;
            spent += size;
            if thread(f, b, &cfg, &dom).is_some() {
                applied = true;
                changed += 1;
                break;
            }
        }
        if !applied {
            break;
        }
    }
    (spent, changed)
}

#[test]
fn thread_only_proven_inputs_and_local_uses() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, types::I64};
    for case in [
        "eq",
        "ne",
        "direct",
        "unknown",
        "store",
        "merged",
        "budget",
        "identical",
        "live-test",
    ] {
        let mut f = ir::Function::new();
        let [entry, left, right, join, yes, no, exit] = [(); 7].map(|_| f.dfg.make_block());
        for block in [entry, left, right, join, yes, no, exit] {
            f.layout.append_block(block);
        }
        let input = f.dfg.append_block_param(entry, I64);
        let tag = f.dfg.append_block_param(join, I64);
        let payload = f.dfg.append_block_param(join, I64);
        let mut pos = FuncCursor::new(&mut f);
        pos.goto_bottom(entry);
        pos.ins().brif(input, left, &[], right, &[]);
        pos.goto_bottom(left);
        let zero = pos.ins().iconst(I64, 0);
        let a = pos.ins().jump(join, &[zero.into(), input.into()]);
        pos.goto_bottom(right);
        let other = match case {
            "unknown" => input,
            "identical" => pos.ins().iconst(I64, 0),
            _ => pos.ins().iconst(I64, 1),
        };
        let b = pos.ins().jump(join, &[other.into(), input.into()]);
        pos.goto_bottom(join);
        let flag = if case == "direct" {
            tag
        } else if case == "store" {
            pos.ins().store(ir::MemFlagsData::new(), payload, input, 0);
            tag
        } else {
            let constant = pos.ins().iconst(I64, 0);
            pos.ins().icmp(
                if case == "ne" {
                    IntCC::NotEqual
                } else {
                    IntCC::Equal
                },
                tag,
                constant,
            )
        };
        pos.ins().brif(flag, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        pos.ins().iadd(payload, input);
        pos.ins().jump(exit, &[]);
        pos.goto_bottom(no);
        let use_value = pos.ins().isub(payload, input);
        if case == "live-test" {
            pos.ins().uextend(I64, flag);
        }
        pos.ins().jump(exit, &[]);
        pos.goto_bottom(exit);
        if case == "merged" {
            pos.ins().iadd(payload, input);
        }
        pos.ins().return_(&[]);
        let mut budget = if case == "budget" { 0 } else { 4096 };
        let before = f.display().to_string();
        let (_, changed) = run(&mut f, &mut budget);
        if matches!(case, "eq" | "ne" | "direct") {
            assert_eq!(changed, 1, "{case}");
            let redirected = if case == "eq" { b } else { a };
            let Data::Jump { destination, .. } = f.dfg.insts[redirected] else {
                panic!()
            };
            assert_eq!(destination.block(&f.dfg.value_lists), no);
            let ValueDef::Result(i, _) = f.dfg.value_def(use_value) else {
                panic!()
            };
            assert_eq!(f.dfg.inst_args(i)[0], f.dfg.block_params(no)[1]);
        } else {
            assert_eq!(changed, 0, "{case}");
            assert_eq!(before, f.display().to_string(), "{case}");
        }
    }
}
