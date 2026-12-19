//! Thread incoming values with a known outcome through a pure dispatch.
//! Keep the original test for unresolved inputs. The selected arm receives
//! the same arguments and must dominate every use we remap.
use super::alias::Flow;
use cranelift_codegen::{
    dominator_tree::DominatorTree,
    entity::EntityRef,
    flowgraph::ControlFlowGraph,
    ir::{self, InstructionData as Data, Opcode as Op, ValueDef, condcodes::{CondCode, IntCC}},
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Threading {
    Direct,
    Relays,
    Partial,
}

fn thread(
    f: &mut ir::Function,
    b: ir::Block,
    cfg: &ControlFlowGraph,
    dom: &DominatorTree,
    mode: Threading,
) -> Option<()> {
    let extended = mode != Threading::Direct;
    let d = &f.dfg;
    let params = d.block_params(b);
    if params.is_empty() || params.len() > 8 || !dom.is_reachable(b) || f.layout.entry_block() == Some(b) {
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
        || [t, u]
            .iter()
            .any(|&arm| cfg.pred_iter(arm).count() != 1 || !dom.block_dominates(b, arm))
    {
        return None;
    }
    // Promotion can leave the private stack address and a tag
    // literal ahead of the comparison. Neither may escape this block.
    let mut first = f.layout.first_inst(b)?;
    let mut prefix = [None; 2];
    for slot in prefix.iter_mut().take(if extended { 2 } else { 1 }) {
        let op = d.insts[first].opcode();
        if op != Op::Iconst && !(extended && op == Op::StackAddr) {
            break;
        }
        *slot = Some(d.first_result(first));
        first = f.layout.next_inst(first)?;
    }
    let condition = d.resolve_aliases(arg);
    // A source Boolean often reaches brif as a zero-extended comparison.
    // Neither name may escape the dispatch if we bypass it.
    let mut compared = condition;
    let (tag, literal, relation) = if first == term {
        (condition, 0, IntCC::NotEqual)
    } else {
        let next = f.layout.next_inst(first)?;
        if next != term && extended && f.layout.next_inst(next) == Some(term)
            && let Data::Unary { opcode: Op::Uextend, arg } = d.insts[next]
            && d.inst_results(next) == [condition]
        {
            compared = d.resolve_aliases(arg);
        } else if next != term {
            return None;
        }
        if d.inst_results(first) != [compared] {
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
        if !extended && !matches!(cond, IntCC::Equal | IntCC::NotEqual) {
            return None;
        }
        if let Some(n) = constant(f, y) {
            (d.resolve_aliases(x), n, cond)
        } else {
            (d.resolve_aliases(y), constant(f, x)?, cond.swap_args())
        }
    };
    if d.value_type(tag) != ir::types::I64 {
        return None;
    }
    let position = params.iter().position(|&p| p == tag)?;
    // Inlined wrappers can forward the entire result tuple through
    // several returns. Only bypass jumps preserving every lane in order.
    let mut join = b;
    let mut relays = Vec::new();
    for _ in 0..if extended { 8 } else { 0 } {
        let mut preds = cfg.pred_iter(join);
        let pred = preds.next()?;
        if preds.next().is_some() {
            break;
        }
        let source = pred.block;
        let Data::Jump { destination, .. } = d.insts[pred.inst] else {
            return None;
        };
        let incoming = d.block_params(source);
        if Some(source) == f.layout.entry_block()
            || !dom.is_reachable(source)
            || f.layout.first_inst(source) != Some(pred.inst)
            || incoming.len() != params.len()
            || !destination.args(&d.value_lists)
                .map(|arg| arg.as_value().map(|v| d.resolve_aliases(v)))
                .eq(incoming.iter().copied().map(Some))
        {
            return None;
        }
        relays.push(source);
        join = source;
    }
    let mut known = [Vec::new(), Vec::new()];
    let mut unknown = false;
    let mut fuel = 32;
    for pred in cfg.pred_iter(join) {
        let (edge, destination) = match d.insts[pred.inst] {
            Data::Jump { destination, .. } => (0, destination),
            Data::Brif { blocks, .. } if mode == Threading::Partial && pred.inst != term => {
                // The CFG identifies the branch instruction. Two arms
                // targeting this join may supply different values.
                let [a, b] = blocks.map(|c| c.block(&d.value_lists) == join);
                if a == b {
                    return None;
                }
                let index = usize::from(b);
                (index, blocks[index])
            }
            _ => return None,
        };
        let v = destination.args(&d.value_lists).nth(position)?.as_value()?;
        let decision = match constant(f, v) {
            Some(n) => super::scalar::compare(relation, 64, n, literal),
            None if extended => super::scalar::edge_outcome(f, v, relation, literal, &mut fuel),
            _ => return None,
        };
        match decision {
            Some(taken) => known[usize::from(!taken)].push((pred.inst, edge)),
            None if mode == Threading::Partial => unknown = true,
            None => return None,
        }
    }
    // When all outcomes are known leave the true inputs in the join
    // and replace its test with a jump. Otherwise keep both successors
    // reachable from the original dispatch. Prefer the larger group.
    let side = usize::from(!unknown || known[1].len() >= known[0].len());
    let targets = [t, u];
    let target = targets[side];
    if (!unknown && known[0].is_empty())
        || known[side].is_empty()
        || [yes, no][side].len(&d.value_lists) != 0
    {
        return None;
    }
    // Bypassing a loop header on entry can make the loop irreducible
    // and hide a provable exit from the latch analysis.
    if unknown && cfg.pred_iter(join).any(|p| {
        !dom.is_reachable(p.block) || dom.is_retreating_edge(p.block, join)
    }) {
        return None;
    }
    // A use after reconvergence would need a new phi. Reject the entire
    // rewrite there, even for a parameter that looks like a constant.
    let mut rewrite = Vec::new();
    let mut names = BTreeMap::new();
    for block in f.layout.blocks() {
        if block == b && relays.is_empty() {
            continue;
        }
        for i in f.layout.block_insts(block) {
            let mut change = false;
            for v in d.inst_values(i) {
                let source = d.resolve_aliases(v);
                // Redirected paths lose dominance by the skipped jumps.
                if !relays.is_empty()
                    && let ValueDef::Param(owner, _) = d.value_def(source)
                    && relays.contains(&owner)
                    && owner != block
                {
                    return None;
                }
                if block == b {
                    continue;
                }
                if (first != term && (source == condition || source == compared))
                    || prefix.contains(&Some(source))
                {
                    return None;
                }
                if let Some(k) = params.iter().position(|&p| p == source) {
                    if !dom.is_reachable(block) {
                        return None;
                    }
                    if dom.block_dominates(target, block) {
                        names.insert(v, k);
                        change = true;
                    } else if !dom.block_dominates(targets[1 - side], block) {
                        return None;
                    }
                }
            }
            if change {
                rewrite.push(i);
            }
        }
    }
    // A tag test may be the final use of the whole tuple. Do not add
    // arguments to an arm which consumes none of them.
    let incoming = if names.is_empty() { Vec::new() } else { params.to_vec() };
    let d = &mut f.stencil.dfg;
    let new: Vec<_> = incoming.iter()
        .map(|&v| d.append_block_param(target, d.value_type(v)))
        .collect();
    for i in rewrite {
        d.map_inst_values(i, |v| names.get(&v).map_or(v, |&k| new[k]));
    }
    for &(i, edge) in &known[side] {
        let destination = match &mut d.insts[i] {
            Data::Jump { destination, .. } => destination,
            Data::Brif { blocks, .. } => &mut blocks[edge],
            _ => unreachable!(),
        };
        if incoming.is_empty() {
            destination.clear(&mut d.value_lists);
        }
        destination.set_block(target, &mut d.value_lists);
    }
    if unknown {
        // The unresolved predecessors still need the complete dispatch.
        // The selected arm now takes the same tuple as the direct edges.
        let Data::Brif { blocks, .. } = &mut d.insts[term] else {
            unreachable!()
        };
        for v in incoming {
            blocks[side].append_argument(v, &mut d.value_lists);
        }
    } else {
        d.insts[term] = Data::Jump {
            opcode: Op::Jump,
            destination: yes,
        };
    }
    Some(())
}

// A short-circuit expression can return its first operand on one edge
// and a computed value on the other. Inlining often separates that join
// from the consumer by several identity jumps. Thread the known edge
// straight to the consumer's arm. Never speculate the second operand.
fn shortcut(
    f: &mut ir::Function,
    consumer: ir::Block,
    cfg: &ControlFlowGraph,
    dom: &DominatorTree,
) -> Option<()> {
    let d = &f.dfg;
    let term = f.layout.last_inst(consumer)?;
    let Data::Brif {
        arg, blocks: arms, ..
    } = d.insts[term]
    else {
        return None;
    };
    let mut block = consumer;
    let mut test = d.resolve_aliases(arg);
    let mut chain = Vec::new();
    let mut common = BTreeMap::new();
    let (branch, side) = loop {
        if chain.len() == 8
            || !dom.is_reachable(block)
            || f.layout.first_inst(block) != f.layout.last_inst(block)
            || Some(block) == f.layout.entry_block()
        {
            return None;
        }
        let ValueDef::Param(owner, pos) = d.value_def(test) else {
            return None;
        };
        let params = d.block_params(block);
        if owner != block || params.len() > 8 {
            return None;
        }
        chain.push((test, f.layout.last_inst(block)?));
        let mut preds = cfg.pred_iter(block);
        let a = preds.next()?.inst;
        let Some(b) = preds.next() else {
            if params.len() != 1 {
                return None;
            }
            let Data::Jump { destination, .. } = d.insts[a] else {
                return None;
            };
            test = d.resolve_aliases(destination.args(&d.value_lists).next()?.as_value()?);
            block = f.layout.inst_block(a)?;
            continue;
        };
        if preds.next().is_some() {
            return None;
        }
        let (branch, other) = if d.insts[a].opcode() == Op::Brif {
            (a, b.inst)
        } else {
            (b.inst, a)
        };
        let Data::Brif { arg, blocks, .. } = d.insts[branch] else {
            return None;
        };
        let Data::Jump { destination, .. } = d.insts[other] else {
            return None;
        };
        let side = blocks
            .iter()
            .position(|c| c.block(&d.value_lists) == block)?;
        let source = f.layout.inst_block(branch)?;
        if !dom.is_reachable(source)
            || !dom.block_dominates(source, block)
            || dom.block_dominates(block, source)
            || blocks[1 - side].block(&d.value_lists) != f.layout.inst_block(other)?
        {
            return None;
        }
        // Only the joined condition may vary. Other live parameters
        // must carry the same dominating SSA value on both edges.
        for (i, &param) in params.iter().enumerate() {
            let x = d.resolve_aliases(blocks[side].args(&d.value_lists).nth(i)?.as_value()?);
            if i == pos as usize {
                if x != d.resolve_aliases(arg) {
                    return None;
                }
            } else {
                let y = d.resolve_aliases(destination.args(&d.value_lists).nth(i)?.as_value()?);
                if x != y || x == param {
                    return None;
                }
                common.insert(param, x);
            }
        }
        break (branch, side);
    };
    let target = arms[side];
    if target.len(&d.value_lists) != 0 {
        return None;
    }
    let mut edits = Vec::new();
    for b in f.layout.blocks() {
        for i in f.layout.block_insts(b) {
            let mut replace = false;
            for v in d.inst_values(i) {
                let x = d.resolve_aliases(v);
                if chain.iter().any(|&(p, user)| p == x && user != i) {
                    return None;
                }
                if common.contains_key(&x) {
                    if !dom.is_reachable(b) {
                        return None;
                    }
                    replace = true;
                }
            }
            if replace {
                edits.push(i)
            }
        }
    }
    let d = &mut f.stencil.dfg;
    for i in edits {
        let replacements: BTreeMap<_, _> = d
            .inst_values(i)
            .filter_map(|v| common.get(&d.resolve_aliases(v)).map(|&x| (v, x)))
            .collect();
        d.map_inst_values(i, |v| replacements.get(&v).copied().unwrap_or(v));
    }
    let dest = d.block_call(target.block(&d.value_lists), &[]);
    let Data::Brif { blocks, .. } = &mut d.insts[branch] else {
        unreachable!()
    };
    blocks[side] = dest;
    Some(())
}

// A loop with a carried continuation flag can have a pure latch
// joining "keep going" and "done". Bypass the latch on the exit edge.
// All surviving inputs to the header now establish the same direction.
fn split_latch(
    f: &mut ir::Function,
    header: ir::Block,
    cfg: &ControlFlowGraph,
    dom: &DominatorTree,
) -> Option<()> {
    let d = &f.dfg;
    if Some(header) == f.layout.entry_block() || !dom.is_reachable(header) {
        return None;
    }
    let term = f.layout.last_inst(header)?;
    let Data::Brif { arg, blocks, .. } = d.insts[term] else {
        return None;
    };
    let flag = d.resolve_aliases(arg);
    // Match the same full-width truth convention as the tag pass.
    if d.value_type(flag) != ir::types::I64 {
        return None;
    }
    let params = d.block_params(header);
    if params.len() > 8 {
        return None;
    }
    let pos = params.iter().position(|&v| v == flag)?;
    let mut entry = None;
    let mut latch = None;
    for p in cfg.pred_iter(header) {
        if !dom.is_reachable(p.block) {
            return None;
        }
        let Data::Jump { destination, .. } = d.insts[p.inst] else {
            return None;
        };
        if dom.block_dominates(header, p.block) {
            if latch.is_some()
                || f.layout.first_inst(p.block) != Some(p.inst)
                || d.block_params(p.block).len() != params.len()
                || !destination
                    .args(&d.value_lists)
                    .zip(d.block_params(p.block))
                    .all(|(a, &b)| a.as_value() == Some(b))
            {
                return None;
            }
            latch = Some(p.block);
        } else {
            let x = destination.args(&d.value_lists).nth(pos)?.as_value()?;
            if entry.replace(usize::from(constant(f, x)? == 0)).is_some() {
                return None;
            }
        }
    }
    let latch = latch?;
    let keep = entry?;
    let exit = blocks[1 - keep];
    let out = exit.block(&d.value_lists);
    if exit.len(&d.value_lists) != 0
        || cfg.pred_iter(out).count() != 1
        || Some(out) == f.layout.entry_block()
        || out == header
        || out == latch
        || out == blocks[keep].block(&d.value_lists)
    {
        return None;
    }
    let ret = f.layout.last_inst(out)?;
    if f.layout.first_inst(out) != Some(ret) || d.insts[ret].opcode() != Op::Return {
        return None;
    }
    let mut done = None;
    let mut continues = false;
    for p in cfg.pred_iter(latch) {
        if !dom.is_reachable(p.block) || !dom.block_dominates(header, p.block) {
            return None;
        }
        let Data::Jump { destination, .. } = d.insts[p.inst] else {
            return None;
        };
        let v = destination.args(&d.value_lists).nth(pos)?.as_value()?;
        if d.resolve_aliases(v) == flag || usize::from(constant(f, v)? == 0) == keep {
            continues = true;
        } else if done.replace(p.inst).is_some() {
            return None;
        }
    }
    if !continues {
        return None;
    }
    let done = done?;
    let remap: Vec<_> = d
        .inst_values(ret)
        .filter_map(|v| {
            params
                .iter()
                .position(|&p| p == d.resolve_aliases(v))
                .map(|i| (v, i))
        })
        .collect();
    let types: Vec<_> = params.iter().map(|&p| d.value_type(p)).collect();
    let d = &mut f.stencil.dfg;
    let new: Vec<_> = types
        .into_iter()
        .map(|ty| d.append_block_param(out, ty))
        .collect();
    d.map_inst_values(ret, |v| {
        remap
            .iter()
            .find(|&&(x, _)| v == x)
            .map_or(v, |&(_, i)| new[i])
    });
    let Data::Jump { destination, .. } = &mut d.insts[done] else {
        unreachable!()
    };
    destination.set_block(out, &mut d.value_lists);
    d.insts[term] = Data::Jump {
        opcode: Op::Jump,
        destination: blocks[keep],
    };
    Some(())
}

pub(super) fn run(
    f: &mut ir::Function,
    budget: &mut usize,
    shortcuts: bool,
    mode: Threading,
    mut trace: Option<&mut String>,
) -> (usize, usize, Option<Flow>) {
    let size = f.dfg.num_insts();
    if size > 2048 || size < 5 || *budget < size {
        return (0, 0, None);
    }
    let mut spent = 0;
    let mut changed = 0;
    let mut scratch: Option<Flow> = None;
    for _ in 0..4 {
        if *budget < size {
            break;
        }
        *budget -= size;
        spent += size;
        let max_len = if mode == Threading::Direct { 3 } else { 4 };
        let mut sites = Vec::new();
        for b in f.layout.blocks() {
            if f.dfg.block_params(b).is_empty() {
                continue;
            }
            let Some(i) = f.layout.last_inst(b) else {
                continue;
            };
            if f.dfg.insts[i].opcode() == Op::Brif && f.layout.block_insts(b).take(max_len + 1).count() <= max_len {
                sites.push(b);
            }
        }
        if sites.is_empty() {
            break;
        }
        let control = if let Some(mut old) = scratch.take() {
            old.refresh_control(f);
            old
        } else {
            Flow::control_only(f)
        };
        let cfg = &control.cfg;
        let dom = &control.domtree;
        let mut applied = false;
        for b in sites.into_iter().take(16) {
            if *budget < size {
                break;
            }
            *budget -= size;
            spent += size;
            let threaded = thread(f, b, cfg, dom, mode).is_some();
            if let Some(log) = trace.as_deref_mut() {
                use std::fmt::Write as _;
                if !log.is_empty() {
                    log.push(',');
                }
                let outcome = if threaded { "thread" } else { "no-thread" };
                let _ = write!(log, "{b}={outcome}");
            }
            if threaded {
                applied = true;
                changed += 1;
                break;
            }
            if !shortcuts || *budget < size || f.layout.first_inst(b) != f.layout.last_inst(b) {
                continue;
            }
            *budget -= size;
            spent += size;
            let latch = split_latch(f, b, cfg, dom).is_some();
            let joined = !latch && shortcut(f, b, cfg, dom).is_some();
            if let Some(log) = trace.as_deref_mut() {
                use std::fmt::Write as _;
                if !log.is_empty() {
                    log.push(',');
                }
                let outcome = if latch {
                    "latch"
                } else if joined {
                    "shortcut"
                } else {
                    "unsupported"
                };
                let _ = write!(log, "{b}={outcome}");
            }
            if latch || joined {
                applied = true;
                changed += 1;
                break;
            }
        }
        if !applied {
            return (spent, changed, Some(control));
        }
        // Reuse storage only. An edit invalidates every edge and
        // dominance fact, even on the last round or on budget exhaustion.
        scratch = Some(control);
    }
    (spent, changed, None)
}

// Scalar cleanup and field forwarding can turn a result handler into a
// pure test. Look only for short joins with a known incoming argument.
// Consume the old flow here so no caller reuses it after redirecting edges.
pub(super) fn revisit(
    f: &mut ir::Function,
    mut flow: Flow,
    mut stale: bool,
    budget: &mut usize,
    mut trace: Option<&mut String>,
) -> (usize, usize) {
    let size = f.dfg.num_insts();
    if !(5..=2048).contains(&size) || *budget < size * 2 {
        return (0, 0);
    }
    let before = *budget;
    *budget -= size;
    let mut attempts = 0;
    let mut changed = 0;
    let mut next = f.layout.entry_block();
    while let Some(b) = next {
        next = f.layout.next_block(b);
        if attempts == 6 || *budget < size {
            break;
        }
        let d = &f.dfg;
        if !(1..=8).contains(&d.block_params(b).len())
            || !f.layout.last_inst(b).is_some_and(|i| d.insts[i].opcode() == Op::Brif)
            || f.layout.block_insts(b).take(5).count() > 4
        {
            continue;
        }
        if stale {
            *budget -= size;
            flow.refresh_control(f);
            stale = false;
            if *budget < size {
                break;
            }
        }
        let known = |p: cranelift_codegen::flowgraph::BlockPredecessor| {
            let data = &d.insts[p.inst];
            matches!(data.opcode(), Op::Jump | Op::Brif)
                && data.branch_destination(&d.jump_tables, &d.exception_tables).iter().any(|edge| {
                    edge.block(&d.value_lists) == b && edge.args(&d.value_lists)
                        .any(|arg| arg.as_value().and_then(|v| constant(f, v)).is_some())
                })
        };
        if flow.cfg.pred_iter(b).nth(1).is_none() || !flow.cfg.pred_iter(b).any(known) {
            continue;
        }
        attempts += 1;
        *budget -= size;
        stale = thread(f, b, &flow.cfg, &flow.domtree, Threading::Partial).is_some();
        changed += usize::from(stale);
        if let Some(log) = trace.as_deref_mut() {
            use std::fmt::Write as _;
            if !log.is_empty() {
                log.push(',');
            }
            let outcome = if stale { "thread" } else { "no-thread" };
            let _ = write!(log, "{b}={outcome}");
        }
    }
    (before - *budget, changed)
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
        "legacy-unknown",
        "both-unknown",
        "store",
        "merged",
        "budget",
        "identical",
        "live-test",
        "forward",
        "legacy-forward",
        "permuted",
        "live-relay",
        "relay-store",
        "deep",
    ] {
        let mut f = ir::Function::new();
        let [entry, left, right, join, yes, no, exit] = [(); 7].map(|_| f.dfg.make_block());
        for block in [entry, left, right, join, yes, no, exit] {
            f.layout.append_block(block);
        }
        let input = f.dfg.append_block_param(entry, I64);
        let tag = f.dfg.append_block_param(join, I64);
        let payload = f.dfg.append_block_param(join, I64);
        let depth = match case {
            "forward" | "legacy-forward" | "permuted" | "live-relay" | "relay-store" => 2,
            "deep" => 9,
            _ => 0,
        };
        let mut relay = join;
        let mut original = payload;
        for _ in 0..depth {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            let x = f.dfg.append_block_param(block, I64);
            let y = f.dfg.append_block_param(block, I64);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(block);
            if case == "relay-store" {
                pos.ins().store(ir::MemFlagsData::new(), y, input, 0);
            }
            let args = if case == "permuted" { [y, x] } else { [x, y] };
            pos.ins().jump(relay, &args.map(Into::into));
            relay = block;
            original = y;
        }
        let mut pos = FuncCursor::new(&mut f);
        pos.goto_bottom(entry);
        pos.ins().brif(input, left, &[], right, &[]);
        pos.goto_bottom(left);
        let zero = pos.ins().iconst(I64, 0);
        let first = if case == "both-unknown" { input } else { zero };
        let a = pos.ins().jump(relay, &[first.into(), input.into()]);
        pos.goto_bottom(right);
        let other = match case {
            "unknown" | "legacy-unknown" | "both-unknown" => input,
            "identical" => pos.ins().iconst(I64, 0),
            _ => pos.ins().iconst(I64, 1),
        };
        let b = pos.ins().jump(relay, &[other.into(), input.into()]);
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
        let sum = pos.ins().iadd(payload, input);
        pos.ins().jump(exit, &[]);
        pos.goto_bottom(no);
        let use_value = pos.ins().isub(payload, input);
        if case == "live-relay" {
            pos.ins().iadd(original, input);
        }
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
        let mut trace = String::new();
        let mode = match case {
            "legacy-forward" | "eq" => Threading::Direct,
            "legacy-unknown" => Threading::Relays,
            _ => Threading::Partial,
        };
        let (_, changed, control) = run(&mut f, &mut budget, true, mode, Some(&mut trace));
        if case == "budget" {
            assert!(control.is_none());
        } else if let Some(control) = control {
            let fresh = Flow::control_only(&f);
            assert_eq!(control.domtree.cfg_postorder(), fresh.domtree.cfg_postorder());
            for block in f.layout.blocks() {
                assert_eq!(control.domtree.idom(block), fresh.domtree.idom(block));
                assert!(control.cfg.succ_iter(block).eq(fresh.cfg.succ_iter(block)));
                assert!(control.cfg.pred_iter(block).eq(fresh.cfg.pred_iter(block)));
            }
        } else {
            assert_ne!(changed, 0, "{case}");
        }
        assert_eq!(trace.matches("=thread").count(), changed, "{case}: {trace}");
        if case == "unknown" {
            assert_eq!(changed, 1);
            let Data::Jump { destination, .. } = f.dfg.insts[a] else { panic!() };
            assert_eq!(destination.block(&f.dfg.value_lists), yes);
            let Data::Jump { destination, .. } = f.dfg.insts[b] else { panic!() };
            assert_eq!(destination.block(&f.dfg.value_lists), join);
            let term = f.layout.last_inst(join).unwrap();
            let Data::Brif { blocks, .. } = f.dfg.insts[term] else { panic!() };
            assert_eq!(blocks[0].block(&f.dfg.value_lists), yes);
            assert!(blocks[0].args(&f.dfg.value_lists).eq([tag.into(), payload.into()]));
            let ValueDef::Result(i, _) = f.dfg.value_def(sum) else { panic!() };
            assert_eq!(f.dfg.inst_args(i)[0], f.dfg.block_params(yes)[1]);
        } else if matches!(case, "eq" | "ne" | "direct" | "forward") {
            assert_eq!(changed, 1, "{case}");
            let redirected = if matches!(case, "eq" | "forward") { b } else { a };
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
#[test]
fn conditional_inputs_skip_only_the_proven_dispatch() {
    use cranelift_codegen::{cursor::{Cursor, FuncCursor}, settings};
    use ir::{AbiParam, InstBuilder, types::I64};
    let flags = settings::Flags::new(settings::builder());
    for (edge, tag, payload) in [(0, 0, true), (1, 1, true), (0, 1, false), (1, 0, false)] {
        let mut f = ir::Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, slow, join, yes, no] = [(); 5].map(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let select = f.dfg.append_block_param(entry, I64);
        let other = f.dfg.append_block_param(entry, I64);
        let result = f.dfg.append_block_param(join, I64);
        let value = f.dfg.append_block_param(join, I64);
        let mut pos = FuncCursor::new(&mut f);
        pos.goto_bottom(entry);
        let known = pos.ins().iconst(I64, tag);
        let args = [known.into(), select.into()];
        let branch = if edge == 0 {
            pos.ins().brif(select, join, &args, slow, &[])
        } else {
            pos.ins().brif(select, slow, &[], join, &args)
        };
        pos.goto_bottom(slow);
        pos.ins().jump(join, &[other.into(), other.into()]);
        pos.goto_bottom(join);
        let zero = pos.ins().iconst(I64, 0);
        let ok = pos.ins().icmp(IntCC::Equal, result, zero);
        let dispatch = pos.ins().brif(ok, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        pos.ins().return_(&[if payload { value } else { select }]);
        pos.goto_bottom(no);
        pos.ins().return_(&[if payload { value } else { other }]);
        cranelift_codegen::verify_function(&f, &flags).unwrap();
        let mut budget = 2048;
        assert_eq!(run(&mut f, &mut budget, true, Threading::Partial, None).1, 1);
        cranelift_codegen::verify_function(&f, &flags).unwrap();
        let pool = &f.dfg.value_lists;
        let Data::Brif { blocks, .. } = f.dfg.insts[branch] else { panic!() };
        assert_eq!(blocks[edge].block(pool), [yes, no][tag as usize]);
        assert_eq!(blocks[1 - edge].block(pool), slow);
        assert_eq!(blocks[edge].len(pool), if payload { 2 } else { 0 });
        let Data::Brif { blocks, .. } = f.dfg.insts[dispatch] else { panic!() };
        assert_eq!(blocks.map(|dest| dest.block(pool)), [yes, no]);
    }
}

#[test]
fn scalar_cleanup_can_expose_a_dispatch_without_changing_control() {
    use cranelift_codegen::{cursor::{Cursor, FuncCursor}, settings};
    use ir::{AbiParam, InstBuilder, TrapCode, types::I64};
    let flags = settings::Flags::new(settings::builder());
    for must_check in [false, true] {
        let mut f = ir::Function::new();
        f.signature.params.resize(2, AbiParam::new(I64));
        f.signature.returns.push(AbiParam::new(I64));
        let [entry, slow, join, yes, no] = [(); 5].map(|_| {
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            b
        });
        let take = f.dfg.append_block_param(entry, I64);
        let unknown = f.dfg.append_block_param(entry, I64);
        let tag = f.dfg.append_block_param(join, I64);
        let payload = f.dfg.append_block_param(join, I64);
        let mut pos = FuncCursor::new(&mut f);
        pos.goto_bottom(entry);
        let zero = pos.ins().iconst(I64, 0);
        let fast = pos.ins().brif(take, join, &[zero.into(), take.into()], slow, &[]);
        pos.goto_bottom(slow);
        let fallback = pos.ins().jump(join, &[unknown.into(), unknown.into()]);
        pos.goto_bottom(join);
        if must_check {
            pos.ins().trapnz(payload, TrapCode::INTEGER_OVERFLOW);
        }
        let copied = pos.ins().iadd(tag, zero);
        let ok = pos.ins().icmp(IntCC::Equal, copied, zero);
        pos.ins().brif(ok, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        pos.ins().return_(&[payload]);
        pos.goto_bottom(no);
        pos.ins().return_(&[tag]);
        let mut budget = 4096;
        assert_eq!(run(&mut f, &mut budget, true, Threading::Partial, None).1, 0);
        let flow = Flow::new(&f);
        let mut counts = super::scalar::Counts { joined: true, ..Default::default() };
        super::scalar::run(&mut f, &flow, &mut counts, &mut budget, true, true);
        assert_eq!(f.dfg.resolve_aliases(copied), tag);
        let before = f.display().to_string();
        let empty = Flow::control_only(&f);
        assert_eq!(revisit(&mut f, empty, false, &mut 1, None), (0, 0));
        assert_eq!(before, f.display().to_string());
        assert_eq!(revisit(&mut f, flow, true, &mut budget, None).1, usize::from(!must_check));
        cranelift_codegen::verify_function(&f, &flags).unwrap();
        let pool = &f.dfg.value_lists;
        let Data::Brif { blocks, .. } = f.dfg.insts[fast] else { panic!() };
        assert_eq!(blocks[0].block(pool), if must_check { join } else { yes });
        let Data::Jump { destination, .. } = f.dfg.insts[fallback] else { panic!() };
        assert_eq!(destination.block(pool), join);
    }
}

#[test]
fn short_circuit_requires_a_pure_join_and_common_payload() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, types::I64};
    for case in [
        "and",
        "or",
        "different",
        "live",
        "impure",
        "other",
        "disabled",
        "budget",
    ] {
        let mut f = ir::Function::new();
        let [entry, right, join, tail, yes, no] = [(); 6].map(|_| f.dfg.make_block());
        for b in [entry, right, join, tail, yes, no] {
            f.layout.append_block(b)
        }
        let x = f.dfg.append_block_param(entry, I64);
        let y = f.dfg.append_block_param(entry, I64);
        let a = f.dfg.append_block_param(join, I64);
        let payload = f.dfg.append_block_param(join, I64);
        let flag = f.dfg.append_block_param(tail, I64);
        let mut c = FuncCursor::new(&mut f);
        c.goto_bottom(entry);
        let first = if case == "other" { y } else { x };
        let args = [first.into(), x.into()];
        let branch = if case == "or" {
            c.ins().brif(x, join, &args, right, &[])
        } else {
            c.ins().brif(x, right, &[], join, &args)
        };
        c.goto_bottom(right);
        let second = if case == "different" { y } else { x };
        c.ins().jump(join, &[y.into(), second.into()]);
        c.goto_bottom(join);
        if case == "impure" {
            c.ins().store(ir::MemFlagsData::new(), y, x, 0);
        }
        c.ins().jump(tail, &[a.into()]);
        c.goto_bottom(tail);
        c.ins().brif(flag, yes, &[], no, &[]);
        for b in [yes, no] {
            c.goto_bottom(b);
            c.ins().iadd(payload, if case == "live" { flag } else { x });
            c.ins().return_(&[]);
        }
        let before = f.display().to_string();
        let mut budget = if case == "budget" { 1 } else { 4096 };
        let (_, changed, _) = run(&mut f, &mut budget, case != "disabled", Threading::Partial, None);
        if matches!(case, "and" | "or") {
            assert_eq!(changed, 1);
            let Data::Brif { blocks, .. } = f.dfg.insts[branch] else {
                panic!()
            };
            let side = usize::from(case == "and");
            assert_eq!(
                blocks[side].block(&f.dfg.value_lists),
                if side == 1 { no } else { yes }
            );
            for b in [yes, no] {
                assert_eq!(f.dfg.inst_args(f.layout.first_inst(b).unwrap())[0], x);
            }
        } else {
            assert_eq!(changed, 0, "{case}");
            assert_eq!(before, f.display().to_string());
        }
    }
}

#[test]
fn carried_exit_requires_a_stable_flag_and_exact_latch_arguments() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, types::I64};
    for case in [
        "positive",
        "inverted",
        "unknown",
        "reordered",
        "unstable",
        "store",
        "live-exit",
        "header-effect",
        "narrow",
    ] {
        let mut f = ir::Function::new();
        let [entry, header, body, step, done, latch, exit] = [(); 7].map(|_| f.dfg.make_block());
        for b in [entry, header, body, step, done, latch, exit] {
            f.layout.append_block(b)
        }
        let x = f.dfg.append_block_param(entry, I64);
        let ty = if case == "narrow" { ir::types::I8 } else { I64 };
        let flag = f.dfg.append_block_param(header, ty);
        let value = f.dfg.append_block_param(header, I64);
        let a = f.dfg.append_block_param(latch, ty);
        let b = f.dfg.append_block_param(latch, I64);
        let mut c = FuncCursor::new(&mut f);
        c.goto_bottom(entry);
        let one = c.ins().iconst(I64, 1);
        let zero = c.ins().iconst(I64, 0);
        let on = if case == "narrow" {
            c.ins().iconst(ty, 1)
        } else {
            one
        };
        let off = if case == "narrow" {
            c.ins().iconst(ty, 0)
        } else {
            zero
        };
        let start = match case {
            "narrow" => on,
            "unknown" => x,
            "inverted" => zero,
            _ => one,
        };
        c.ins().jump(header, &[start.into(), x.into()]);
        c.goto_bottom(header);
        if case == "header-effect" {
            c.ins().store(ir::MemFlagsData::new(), value, x, 0);
        }
        if case == "inverted" {
            c.ins().brif(flag, exit, &[], body, &[]);
        } else {
            c.ins().brif(flag, body, &[], exit, &[]);
        }
        c.goto_bottom(body);
        c.ins().brif(value, step, &[], done, &[]);
        c.goto_bottom(step);
        let next = c.ins().isub(value, one);
        let state = if case == "unstable" { x } else { flag };
        c.ins().jump(latch, &[state.into(), next.into()]);
        c.goto_bottom(done);
        let stop = if case == "inverted" { one } else { off };
        let end = c.ins().jump(latch, &[stop.into(), value.into()]);
        c.goto_bottom(latch);
        if case == "store" {
            c.ins().store(ir::MemFlagsData::new(), a, b, 0);
        }
        let args = if case == "reordered" {
            [b.into(), a.into()]
        } else {
            [a.into(), b.into()]
        };
        c.ins().jump(header, &args);
        c.goto_bottom(exit);
        if case == "live-exit" {
            c.ins().iadd(x, value);
        }
        let ret = c.ins().return_(&[value]);
        let before = f.display().to_string();
        let mut budget = 4096;
        let (_, changed, _) = run(&mut f, &mut budget, true, Threading::Partial, None);
        if matches!(case, "positive" | "inverted") {
            assert_eq!(changed, 1);
            let Data::Jump { destination, .. } = f.dfg.insts[end] else {
                panic!()
            };
            assert_eq!(destination.block(&f.dfg.value_lists), exit);
            assert_eq!(f.dfg.inst_args(ret)[0], f.dfg.block_params(exit)[1]);
        } else {
            assert_eq!(changed, 0, "{case}");
            assert_eq!(before, f.display().to_string());
        }
    }
}
// Plan all diamonds on the original CFG. Each arm belongs to exactly
// one branch and ends in a jump or return, so no two plans can remove the same
// block or remove a branch site. A common join has at least two incoming
// edges and cannot itself be a removable arm.
pub(super) fn select_diamonds(
    f: &mut ir::Function,
    budget: &mut usize,
    steps: bool,
    mut trace: Option<&mut String>,
) -> (usize, usize) {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::InstBuilder;
    let size = f.dfg.num_insts();
    if !(4..=2048).contains(&size) || size > *budget {
        return (0, 0);
    }
    *budget -= size;
    let mut cfg = None;
    let mut plans = Vec::new();
    for b in f.layout.blocks() {
        let Some(term) = f.layout.last_inst(b) else {
            continue;
        };
        let Data::Brif { arg, blocks, .. } = f.dfg.insts[term] else {
            continue;
        };
        let d = &f.dfg;
        let arms = blocks.map(|edge| edge.block(&d.value_lists));
        if arms[0] == arms[1] || arms.contains(&b) {
            continue;
        }
        let inspect = |arm| {
            if !d.block_params(arm).is_empty() || Some(arm) == f.layout.entry_block() {
                return None;
            }
            let end = f.layout.last_inst(arm)?;
            let join = match d.insts[end] {
                Data::Jump { destination, .. } => Some(destination.block(&d.value_lists)),
                Data::MultiAry { opcode: Op::Return, .. } => None,
                _ => return None,
            };
            let start = f.layout.first_inst(arm)?;
            // Moving a step into the branch's block requires total
            // arithmetic. In particular a checked update must already
            // have lost both the overflow flag and the trap.
            let step = if d.insts[start].opcode() == Op::Iconst {
                f.layout.next_inst(start)?
            } else {
                start
            };
            if step != end {
                if !steps || f.layout.next_inst(step) != Some(end)
                    || !matches!(d.insts[step].opcode(), Op::Iadd | Op::Isub | Op::Band | Op::Bor | Op::Bxor)
                    || !matches!(d.value_type(d.first_result(step)), ir::types::I32 | ir::types::I64)
                {
                    return None;
                }
            }
            Some((end, join, step != end))
        };
        let [Some((left, join, left_step)), Some((right, other, right_step))] = arms.map(inspect) else {
            continue;
        };
        // Two direct returns share the function's result signature. Never
        // combine a return with a jump or bypass cleanup on either path.
        let arity = join.map_or_else(|| f.signature.returns.len(), |j| d.block_params(j).len());
        if join != other || join.is_some_and(|j| arms.contains(&j)) || arity > 4 {
            continue;
        }
        let mut args = Vec::new();
        let mut selects = 0;
        for (x, y) in d.inst_values(left).zip(d.inst_values(right)) {
            let [x, y] = [x, y].map(|v| d.resolve_aliases(v));
            if x != y {
                if !matches!(
                    d.value_type(x),
                    ir::types::I8 | ir::types::I16 | ir::types::I32 | ir::types::I64
                ) {
                    break;
                }
                selects += 1;
            }
            args.push((x, y));
        }
        // Avoid serializing a multi-output update through selects. In
        // particular, a selected cursor can delay the next memory access.
        let step = left_step || right_step;
        if args.len() != arity || selects > if step { 1 } else { 2 } {
            continue;
        }
        let graph = cfg.get_or_insert_with(|| ControlFlowGraph::with_function(f));
        if arms.iter().any(|&arm| graph.pred_iter(arm).count() != 1) {
            continue;
        }
        plans.push((b, term, arg, arms, join, args, step));
        if plans.len() == 16 {
            break;
        }
    }
    let count = plans.len();
    for (b, term, arg, arms, join, args, steps) in plans {
        // Each arm has just this predecessor, no parameters and only
        // total expressions. Preserve operand order within each arm.
        for arm in arms {
            let last = f.layout.last_inst(arm).unwrap();
            while let Some(start) = f.layout.first_inst(arm).filter(|&i| i != last) {
                f.layout.remove_inst(start);
                f.layout.insert_inst(start, term);
            }
            f.layout.remove_block_and_insts(arm);
        }
        let mut cursor = FuncCursor::new(f).at_inst(term);
        let values = args.into_iter().map(|(x, y)| {
            if x == y { x } else { cursor.ins().select(arg, x, y) }
        });
        if let Some(join) = join {
            let args: Vec<_> = values.map(Into::into).collect();
            let destination = f.dfg.block_call(join, &args);
            f.dfg.insts[term] = Data::Jump {
                opcode: Op::Jump,
                destination,
            };
        } else {
            let results: Vec<_> = values.collect();
            cursor.ins().return_(&results);
            f.layout.remove_inst(term);
        }
        if let Some(log) = trace.as_deref_mut() {
            use std::fmt::Write as _;
            if !log.is_empty() {
                log.push(',');
            }
            let kind = if join.is_some() { "select" } else { "select-return" };
            let _ = write!(log, "{b}={kind}");
            if steps { log.push_str("+step"); }
        }
    }
    (size, count)
}

// Collapse straight-line inline continuations. For an inlined constructor,
// coalesce only the entry chain so loop recognizers still see the original body.
// Count even unreachable edges, but only substitute parameters on paths known
// reachable from entry. Unreachable cycles need not satisfy SSA dominance.
pub(super) fn linear(
    f: &mut ir::Function, budget: &mut usize, mut sites: Option<&mut String>,
    exposed_return: &mut bool, entry_only: bool,
) -> (usize, Option<usize>) {
    let n = f.dfg.num_blocks();
    if n < 3 || n > 1024 || n + f.dfg.num_insts() > *budget {
        return (0, None);
    }
    let mut cost = n + f.dfg.num_insts();
    *budget -= cost;
    let Some(entry) = f.layout.entry_block() else { return (cost, Some(0)) };
    let mut local = [(0u8, false); 32];
    let mut large;
    let incoming = if n <= local.len() {
        &mut local[..n]
    } else {
        large = vec![(0u8, false); n];
        &mut large[..]
    };
    incoming[entry.index()].1 = true;
    for block in f.layout.blocks() {
        let live = incoming[block.index()].1;
        let Some(last) = f.layout.last_inst(block) else { continue };
        let d = &f.dfg;
        // A single table can have many destinations. Reserve their work
        // before traversing it, including any substitutions a jump may need.
        let edges = d.insts[last].branch_destination(&d.jump_tables, &d.exception_tables);
        let args = match d.insts[last] {
            Data::Jump { destination, .. } => destination.len(&d.value_lists),
            _ => 0,
        };
        let charge = edges.len() + args;
        if charge > *budget {
            return (cost, None);
        }
        *budget -= charge;
        cost += charge;
        for edge in edges {
            let (count, reached) = &mut incoming[edge.block(&d.value_lists).index()];
            *count = count.saturating_add(1);
            *reached |= live;
        }
    }
    let mut block = entry;
    let mut merged = 0;
    while let Some(next) = f.layout.next_block(block) {
        if entry_only && block != entry { break; }
        let d = &f.dfg;
        let jump = f.layout.last_inst(block).and_then(|i| match d.insts[i] {
            Data::Jump { destination, .. } if destination.block(&d.value_lists) == next => Some((i, destination)),
            _ => None,
        });
        let Some((last, destination)) = jump else {
            block = next;
            continue;
        };
        let refusal = match incoming[next.index()] {
            (_, false) => Some("unreached"),
            (1, true) if f.layout.is_cold(block) != f.layout.is_cold(next) => Some("temperature"),
            (1, true) if d.block_params(next).len() > 16 => Some("arguments"),
            (1, true) => None,
            _ => Some("predecessors"),
        };
        if let Some(log) = sites.as_deref_mut() {
            use std::fmt::Write as _;
            if !log.is_empty() { log.push(','); }
            let reason = refusal.unwrap_or("merged");
            write!(log, "{block}/{last}->{next}={reason}").unwrap();
        }
        if refusal.is_none() {
            let d = &mut f.dfg;
            // Ordinary jumps carry only SSA values. Remove parameters from
            // the end so each remaining index still names its original value.
            for i in (0..d.block_params(next).len()).rev() {
                let param = d.block_params(next)[i];
                let arg = destination.args(&d.value_lists).nth(i).unwrap().as_value().unwrap();
                d.remove_block_param(param);
                d.change_to_alias(param, arg);
            }
            f.layout.remove_inst(last);
            while let Some(inst) = f.layout.first_inst(next) {
                f.layout.remove_inst(inst);
                f.layout.append_inst(inst, block);
            }
            // Only a return with at most one constant can become a
            // selectable arm. Coalesce notifications across all merges.
            if !*exposed_return && let Some(end) = f.layout.last_inst(block)
                && f.dfg.insts[end].opcode() == Op::Return
                && let Some(first) = f.layout.first_inst(block)
            {
                *exposed_return = first == end || (f.dfg.insts[first].opcode() == Op::Iconst
                    && f.layout.next_inst(first) == Some(end));
            }
            f.layout.remove_block(next);
            merged += 1;
        } else {
            block = next;
        }
    }
    (cost, Some(merged))
}

#[test]
fn linear_charges_before_editing_and_preserves_dead_cycles() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, types::I64};

    for size in [3, 32, 33, 1024, 1025] {
        let mut f = ir::Function::new();
        let blocks: Vec<_> = (0..size).map(|_| f.dfg.make_block()).collect();
        for &b in &blocks {
            f.layout.append_block(b);
        }
        let params: Vec<_> = blocks.iter().map(|&b| f.dfg.append_block_param(b, I64)).collect();
        let mut c = FuncCursor::new(&mut f);
        for i in 0..size {
            c.goto_bottom(blocks[i]);
            if i + 1 == size {
                c.ins().return_(&[]);
            } else {
                c.ins().jump(blocks[i + 1], &[params[i].into()]);
            }
        }
        let before = f.display().to_string();
        let cost = size * 2 + (size - 1) * 2;
        for limit in [0, cost - 1, cost - 1, cost] {
            let mut budget = limit;
            let (used, merged) = linear(&mut f, &mut budget, None, &mut false, false);
            assert_eq!(used + budget, limit);
            if size <= 1024 && limit == cost {
                assert_eq!(merged, Some(size - 1));
                assert_eq!(f.layout.blocks().count(), 1);
                assert_eq!(f.dfg.resolve_aliases(params[size - 1]), params[0]);
            } else {
                assert_eq!(merged, None);
                assert_eq!(before, f.display().to_string());
            }
        }
    }

    let mut f = ir::Function::new();
    let [entry, a, b] = [(); 3].map(|_| f.dfg.make_block());
    for block in [entry, a, b] {
        f.layout.append_block(block);
    }
    let mut c = FuncCursor::new(&mut f);
    c.goto_bottom(entry);
    c.ins().return_(&[]);
    c.goto_bottom(a);
    c.ins().jump(b, &[]);
    c.goto_bottom(b);
    c.ins().jump(a, &[]);
    let before = f.display().to_string();
    let mut budget = 100;
    let mut sites = String::new();
    assert_eq!(linear(&mut f, &mut budget, Some(&mut sites), &mut false, false), (8, Some(0)));
    assert!(sites.ends_with("=unreached"));
    assert_eq!(before, f.display().to_string());
}

#[test]
fn linear_counts_table_destinations_before_merging() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, types::I32};

    let mut f = ir::Function::new();
    let [entry, middle, exit] = [(); 3].map(|_| f.dfg.make_block());
    for block in [entry, middle, exit] {
        f.layout.append_block(block);
    }
    let index = f.dfg.append_block_param(entry, I32);
    let default = f.dfg.block_call(middle, &[]);
    let other = f.dfg.block_call(exit, &[]);
    // With a wrapping byte counter the following jump would appear to
    // be the only predecessor of exit.
    let table = f.create_jump_table(ir::JumpTableData::new(default, &[other; 256]));
    let mut c = FuncCursor::new(&mut f);
    c.goto_bottom(entry);
    c.ins().br_table(index, table);
    c.goto_bottom(middle);
    c.ins().jump(exit, &[]);
    c.goto_bottom(exit);
    c.ins().return_(&[]);
    let before = f.display().to_string();
    for (limit, expected) in [(262, (6, None)), (263, (263, None)), (264, (264, Some(0)))] {
        let mut budget = limit;
        assert_eq!(linear(&mut f, &mut budget, None, &mut false, false), expected);
        assert_eq!(before, f.display().to_string());
    }
}
