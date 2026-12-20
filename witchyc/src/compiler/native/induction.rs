//! Post-inline natural loop queries. Equivalence is a simultaneous
//! invariant on the header's incoming edges. Only bypass a latch after proving it
//! finite, effect free and preserving every observed exit value.
mod stride;
pub(super) mod unused;
use super::alias::Flow;
use cranelift_codegen::{
    ir::{
        Block, Function, Inst, InstructionData as Data, Opcode as Op, Value, ValueDef, condcodes::CondCode, types::I64,
    },
    loop_analysis::{Loop, LoopAnalysis},
};

#[derive(Default)]
pub(super) struct Counts {
    pub calls: Vec<Block>,
    pub visits: usize,
    pub oriented: Vec<Inst>,
    pub headers: usize,
    pub sites: Option<String>,
    pub merged: usize,
    pub forwarded: usize,
    pub exposed_frame: bool,
    pub strength: bool,
    pub strides: usize,
    pub joins: usize,
    pub declined: usize,
}

struct Incoming {
    inst: Inst,
    latch: bool,
    values: Vec<Value>,
}

struct Header {
    block: Block,
    inputs: Vec<Incoming>,
}

impl Header {
    fn discover(f: &Function, flow: &Flow, loops: &LoopAnalysis, lp: Loop) -> Option<Self> {
        let header = Self::incoming(f, flow, loops.loop_header(lp), |b| loops.is_in_loop(b, lp))?;
        (header.inputs.iter().any(|e| e.latch) && header.inputs.iter().any(|e| !e.latch))
            .then_some(header)
    }

    fn incoming(
        f: &Function,
        flow: &Flow,
        block: Block,
        is_latch: impl Fn(Block) -> bool,
    ) -> Option<Self> {
        let d = &f.dfg;
        let width = d.block_params(block).len();
        if !(1..=12).contains(&width) {
            return None;
        }
        let mut inputs = Vec::new();
        for edge in flow.cfg.pred_iter(block) {
            let data = &d.insts[edge.inst];
            if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                return None;
            }
            let latch = is_latch(edge.block);
            for call in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                if call.block(&d.value_lists) != block {
                    continue;
                }
                if inputs.len() == 8 {
                    return None;
                }
                let values = call
                    .args(&d.value_lists)
                    .map(|v| v.as_value().map(|arg| d.resolve_aliases(arg)))
                    .collect::<Option<Vec<_>>>()?;
                if values.len() != width {
                    return None;
                }
                inputs.push(Incoming {
                    inst: edge.inst,
                    latch,
                    values,
                });
            }
        }
        (!inputs.is_empty()).then_some(Self { block, inputs })
    }

    // Inner loops can trade a load for several moves at each entry
    // and exit. Price one move per incoming argument before compaction.
    // Require a visible unsigned upper bound with enough room to repay
    // that cost. This is a preference only, never used to prove safety.
    fn room_for_fields(&self, f: &Function, loops: &LoopAnalysis, lp: Loop) -> bool {
        use cranelift_codegen::ir::condcodes::IntCC;
        if loops.loop_parent(lp).is_none() {
            return true;
        }
        let d = &f.dfg;
        let Some(term) = f.layout.last_inst(self.block) else { return false };
        let Data::Brif { arg, blocks, .. } = d.insts[term] else { return false };
        if !loops.is_in_loop(blocks[0].block(&d.value_lists), lp)
            || loops.is_in_loop(blocks[1].block(&d.value_lists), lp)
        {
            return false;
        }
        let ValueDef::Result(mut test, 0) = d.value_def(d.resolve_aliases(arg)) else { return false };
        if d.insts[test].opcode() == Op::Uextend {
            let ValueDef::Result(cmp, 0) = d.value_def(d.resolve_aliases(d.inst_args(test)[0]))
                else { return false };
            test = cmp;
        }
        let Data::IntCompare { cond, args: [x, y], .. } = d.insts[test] else { return false };
        let (cursor, end) = match cond {
            IntCC::UnsignedLessThan => (x, y),
            IntCC::UnsignedGreaterThan => (y, x),
            _ => return false,
        };
        let cost = self.inputs.iter().map(|edge| edge.values.len()).sum::<usize>();
        d.block_params(self.block).contains(&d.resolve_aliases(cursor))
            && literal(f, end).is_some_and(|bound| bound > cost as u64)
    }

    // Every path into this set of block parameters must carry the same
    // dominating value. Cycles only copy an already established value.
    // No instruction (including a potentially trapping seed) moves.
    fn invariant(&self, f: &Function, flow: &Flow, slot: usize, fuel: &mut usize) -> Option<Value> {
        let d = &f.dfg;
        let seed = self.inputs.iter().find(|edge| !edge.latch)?.values[slot];
        let owner = match d.value_def(seed) {
            ValueDef::Result(i, _) => f.layout.inst_block(i)?,
            ValueDef::Param(block, _) => block,
            _ => return None,
        };
        if owner == self.block || !flow.domtree.block_dominates(owner, self.block) {
            return None;
        }
        let mut work = [seed; 16];
        let mut seen = [seed; 16];
        let mut count = 0;
        work[0] = d.block_params(self.block)[slot];
        let mut pending = 1usize;
        while pending != 0 {
            pending -= 1;
            let v = work[pending];
            *fuel = fuel.checked_sub(1)?;
            if same(f, v, seed) || seen[..count].contains(&v) {
                continue;
            }
            // A select copies one of two already evaluated inputs. Prove
            // both with the same worklist, leaving the condition and all
            // operand evaluations in place, even on a cyclic latch.
            if let ValueDef::Result(i, 0) = d.value_def(v)
                && d.insts[i].opcode() == Op::Select
            {
                *seen.get_mut(count)? = v;
                count += 1;
                let [_, yes, no] = d.inst_args(i) else { return None };
                for arg in [yes, no] {
                    *work.get_mut(pending)? = d.resolve_aliases(*arg);
                    pending += 1;
                }
                continue;
            }
            let ValueDef::Param(block, index) = d.value_def(v) else {
                return None;
            };
            if block != self.block && !flow.domtree.block_dominates(self.block, block) {
                return None;
            }
            *seen.get_mut(count)? = v;
            count += 1;
            let mut found = false;
            for pred in flow.cfg.pred_iter(block) {
                // Scalar folding may have disconnected an incoming arm.
                // Keep its edge arguments intact for the CLIF verifier.
                if !flow.domtree.is_reachable(pred.block) {
                    continue;
                }
                let data = &d.insts[pred.inst];
                if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                    return None;
                }
                for call in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                    *fuel = fuel.checked_sub(1)?;
                    if call.block(&d.value_lists) == block {
                        if index >= 12 {
                            return None;
                        }
                        let arg = call.args(&d.value_lists).nth(index as usize)?.as_value()?;
                        *work.get_mut(pending)? = d.resolve_aliases(arg);
                        pending += 1;
                        found = true;
                    }
                }
            }
            if !found {
                return None;
            }
        }
        Some(seed)
    }

    fn equivalent(&self, ctx: &Updates<'_>, a: usize, b: usize, fuel: &mut usize) -> bool {
        let f = ctx.f;
        let params = f.dfg.block_params(self.block);
        self.inputs.iter().all(|edge| {
            let x = edge.values[a];
            let y = edge.values[b];
            if same(f, x, y) {
                return true;
            }
            if !edge.latch {
                return false;
            }
            if x == params[a] && y == params[b] {
                return true;
            }
            if let (Some((add, step)), Some((other, by))) =
                (update(f, x, params[a]), update(f, y, params[b]))
                && add == other && same(f, step, by)
            {
                return true;
            }
            congruent(ctx, Some([params[a], params[b]]), x, y, 5, fuel)
        })
    }

    fn detach(&self, f: &mut Function, from: usize) -> Value {
        let d = &mut f.dfg;
        let remove = d.block_params(self.block)[from];
        // A brif can supply both incoming edges. Visit its instruction
        // once, and edit every arm which targets this header.
        for (i, edge) in self.inputs.iter().enumerate() {
            if self.inputs[..i].iter().any(|e| e.inst == edge.inst) {
                continue;
            }
            for call in d.insts[edge.inst]
                .branch_destination_mut(&mut d.jump_tables, &mut d.exception_tables)
            {
                if call.block(&d.value_lists) == self.block {
                    call.remove(from, &mut d.value_lists);
                }
            }
        }
        d.remove_block_param(remove);
        remove
    }

    fn apply(&self, f: &mut Function, edits: &[(usize, Value)]) {
        for &(from, keep) in edits.iter().rev() {
            let remove = self.detach(f, from);
            f.dfg.change_to_alias(remove, keep);
        }
    }
}

// Use the complete operand census, including unreachable blocks. Validate
// every incoming arm before editing any argument. Never touch ABI inputs.
pub(super) fn prune(f: &mut Function, flow: &Flow, block: Block, uses: &mut [u16]) -> usize {
    let params = f.dfg.block_params(block);
    if !(1..=12).contains(&params.len()) || Some(block) == f.layout.entry_block()
        || !params.iter().any(|v| uses[v.as_u32() as usize] == 0)
    {
        return 0;
    }
    let Some(join) = Header::incoming(f, flow, block, |_| false) else { return 0 };
    let mut removed = 0;
    for slot in (0..params.len()).rev() {
        let param = f.dfg.block_params(block)[slot];
        if uses[param.as_u32() as usize] != 0 {
            continue;
        }
        for edge in &join.inputs {
            uses[edge.values[slot].as_u32() as usize] -= 1;
        }
        join.detach(f, slot);
        removed += 1;
    }
    removed
}

// A forwarded stack address can still appear in an unused latch argument.
// Compute fresh use counts after removing the invariant columns. Charge the
// scan, edges and the caller's follow-up promotion to the same module limit.
pub(super) fn prune_forwarded(
    f: &mut Function, flow: &Flow, budget: &mut usize,
) -> Option<(usize, usize)> {
    let n = f.dfg.num_insts();
    if n > 256 || f.dfg.num_blocks() > 32 || f.dfg.num_values() > 512 || 2 * n > *budget
        || f.sized_stack_slots.values().any(|slot| slot.key.is_some())
    {
        return None;
    }
    *budget -= 2 * n;
    let mut uses = [0u16; 512];
    let mut operands = 0;
    for block in f.layout.blocks() {
        for i in f.layout.block_insts(block) {
            for v in f.dfg.inst_values(i) {
                if operands == 1024 || *budget == 0 {
                    return None;
                }
                *budget -= 1;
                operands += 1;
                uses[f.dfg.resolve_aliases(v).as_u32() as usize] += 1;
            }
        }
    }
    let mut removed = 0;
    for &block in flow.domtree.cfg_postorder() {
        removed += prune(f, flow, block, &mut uses);
    }
    Some((2 * n + operands, removed))
}

// Removing a final consumer can leave a loop-carried computation alive
// solely through its own backedge. Treat every use outside the validated
// columns and scalar whitelist as observable, then propagate demand back
// through both kinds of definition. Detach dead columns before scalar DCE.
pub(super) fn dead_cycles(
    f: &mut Function, flow: &Flow, pure: &[Inst], uses: &mut [u16],
) -> usize {
    let d = &f.dfg;
    let order = flow.domtree.cfg_postorder();
    if !order.iter().any(|&b| !d.block_params(b).is_empty()
        && flow.cfg.pred_iter(b).any(|p| flow.domtree.block_dominates(b, p.block)))
    {
        return 0;
    }
    let mut joins = Vec::new();
    let mut external = uses.to_vec();
    let mut inputs = Vec::new();
    let mut ranges = vec![0..0; uses.len()];
    let mut record = |result: Value, args: &mut dyn Iterator<Item = Value>| {
        let start = inputs.len();
        for v in args {
            let id = d.resolve_aliases(v).as_u32() as usize;
            external[id] -= 1;
            inputs.push(id);
        }
        ranges[result.as_u32() as usize] = start..inputs.len();
    };
    for &inst in pure {
        // Multi-result operations can have live overflow flags.
        if let &[result] = d.inst_results(inst) {
            record(result, &mut d.inst_values(inst));
        }
    }
    for &block in order {
        if Some(block) == f.layout.entry_block() {
            continue;
        }
        let Some(join) = Header::incoming(f, flow, block, |_| false) else { continue };
        for (slot, &param) in d.block_params(block).iter().enumerate() {
            record(param, &mut join.inputs.iter().map(|edge| edge.values[slot]));
        }
        joins.push(join);
    }
    let mut work: Vec<_> = external.iter().enumerate()
        .filter_map(|(id, &n)| (n != 0).then_some(id)).collect();
    while let Some(id) = work.pop() {
        for &arg in &inputs[ranges[id].clone()] {
            if external[arg] == 0 {
                external[arg] = 1;
                work.push(arg);
            }
        }
    }
    let mut removed = 0;
    for join in joins {
        for slot in (0..f.dfg.block_params(join.block).len()).rev() {
            let param = f.dfg.block_params(join.block)[slot];
            if external[param.as_u32() as usize] != 0 {
                continue;
            }
            for edge in &join.inputs {
                uses[edge.values[slot].as_u32() as usize] -= 1;
            }
            join.detach(f, slot);
            removed += 1;
        }
    }
    removed
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Columns {
    All,
    AfterInduction,
    PrivateAddresses,
    Reachable,
}

#[derive(Default)]
pub(super) struct ColumnChanges {
    pub visits: usize,
    pub removed: usize,
    pub exposed_frame: bool,
}

// Coalesce columns that agree on every incoming edge. No transitive
// loop assumption is needed. Even different inputs on successive
// iterations are fine if both columns carry the same value each time.
pub(super) fn merge_columns(
    f: &mut Function,
    flow: &Flow,
    remaining: &mut usize,
    mut log: Option<&mut String>,
    candidates: Option<&[Block]>,
    mode: Columns,
) -> ColumnChanges {
    let n = f.dfg.num_insts();
    if !(3..=2048).contains(&n) || n > *remaining {
        return ColumnChanges::default();
    }
    let mut visits = n;
    *remaining -= n;
    let mut fuel = (*remaining).min(2048);
    let mut removed = 0;
    let order = flow.domtree.cfg_postorder();
    let blocks = candidates.unwrap_or(order);
    let reachable = mode == Columns::Reachable;
    let forward = matches!(mode, Columns::AfterInduction | Columns::PrivateAddresses);
    let mut exposed_frame = false;
    let minimum = if forward { 1 } else { 2 };
    // When consulting incoming equivalences, finish every query against
    // one argument revision before detaching any column.
    let mut deferred = Vec::new();
    for i in 0..blocks.len() {
        let block = blocks[if candidates.is_some() { i } else { blocks.len() - 1 - i }];
        let width = f.dfg.block_params(block).len();
        if !(minimum..=12).contains(&width) || Some(block) == f.layout.entry_block() {
            continue;
        }
        let Some(mut join) = Header::incoming(f, flow, block, |_| false) else {
            continue;
        };
        let cost = (width * (width - 1) / 2 + usize::from(forward) * width) * join.inputs.len();
        if cost > fuel {
            break;
        }
        visits += cost;
        *remaining -= cost;
        fuel -= cost;
        if reachable {
            // Keep disconnected edges for arity repair. Only executable
            // predecessors constrain equality of the two live columns.
            for edge in &mut join.inputs {
                let pred = f.layout.inst_block(edge.inst).expect("current CFG predecessor");
                if flow.domtree.is_reachable(pred) {
                    for value in &mut edge.values {
                        *value = flow.resolved(f, *value);
                    }
                } else {
                    edge.values.clear();
                }
            }
        }
        let params = f.dfg.block_params(block);
        let mut edits = Vec::new();
        let mut forwarded = 0;
        for b in 0..width {
            // A header edit can leave an invariant threaded through
            // every arm of an inner branch. Work in reverse postorder so
            // each replacement immediately exposes the next join. Require
            // the same SSA value on every arm, including dead predecessors.
            if forward {
                let value = join.inputs[0].values[b];
                // Inlining can leave a local address threaded through
                // a fallback even when the callee now takes its value.
                // Forward only the exact SSA address. Whether the word
                // still escapes or is initialized is a separate check.
                let address = matches!(f.dfg.value_def(value), ValueDef::Result(i, 0)
                    if f.dfg.insts[i].opcode() == Op::StackAddr);
                let owner = match f.dfg.value_def(value) {
                    ValueDef::Result(i, _) => f.layout.inst_block(i),
                    ValueDef::Param(owner, _) => Some(owner),
                    ValueDef::Union(..) => None,
                };
                if (address || mode == Columns::AfterInduction)
                    && owner.is_some_and(|p| p != block && flow.domtree.block_dominates(p, block))
                    && join.inputs.iter().all(|edge| edge.values[b] == value)
                {
                    edits.push((b, value));
                    exposed_frame |= address;
                    forwarded += 1;
                    continue;
                }
            }
            for a in 0..b {
                if f.dfg.value_type(params[a]) == f.dfg.value_type(params[b])
                    && join
                        .inputs
                        .iter()
                        .all(|e| e.values.is_empty() || same(f, e.values[a], e.values[b]))
                {
                    edits.push((b, params[a]));
                    break;
                }
            }
        }
        if !edits.is_empty() {
            if let Some(trace) = log.as_deref_mut() {
                use std::fmt::Write;
                if !trace.is_empty() {
                    trace.push(',');
                }
                let _ = write!(trace, "{block}={}", edits.len());
                if forwarded != 0 {
                    let _ = write!(trace, "/forward={forwarded}");
                }
            }
            removed += edits.len();
            if reachable {
                deferred.push((join, edits));
            } else {
                join.apply(f, &edits);
            }
        }
    }
    for (join, edits) in deferred {
        join.apply(f, &edits);
    }
    ColumnChanges { visits, removed, exposed_frame }
}

fn literal(f: &Function, v: Value) -> Option<u64> {
    let d = &f.dfg;
    let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else { return None };
    match d.insts[i] {
        Data::UnaryImm { opcode: Op::Iconst, imm } => Some(imm.bits() as u64),
        _ => None,
    }
}

// A positive wrapping step terminates under i < end only if the last
// increment fits. Recognize both constant limits and the saturated
// end used by strip mining, select(n > k, n - k, 0).
fn strip_limit(f: &Function, end: Value, step: u64) -> Option<Value> {
    use cranelift_codegen::ir::condcodes::IntCC;
    let d = &f.dfg;
    let ValueDef::Result(i, 0) = d.value_def(end) else { return None };
    if d.insts[i].opcode() != Op::Select { return None; }
    let [test, diff, zero] = d.inst_args(i) else { return None };
    let ValueDef::Result(c, 0) = d.value_def(d.resolve_aliases(*test)) else { return None };
    let ValueDef::Result(s, 0) = d.value_def(d.resolve_aliases(*diff)) else { return None };
    let Data::IntCompare { cond: IntCC::UnsignedGreaterThan, args, .. } = d.insts[c] else { return None };
    let [n, k] = args.map(|v| d.resolve_aliases(v));
    (d.insts[s].opcode() == Op::Isub
        && d.inst_args(s).iter().map(|&v| d.resolve_aliases(v)).eq([n, k])
        && literal(f, k).is_some_and(|k| k >= step - 1)
        && literal(f, *zero) == Some(0)).then_some(n)
}

struct Bypass {
    term: Inst,
    exit: cranelift_codegen::ir::BlockCall,
    seed: Value,
    // A downstream maximum can observe the seed even when we do
    // not materialize a separate exit value for a strip.
    observed_above: Option<Value>,
    descending: bool,
    step: u64,
    extremum: Option<(Inst, Value, Value)>,
}

fn empty_loop(
    f: &Function, flow: &Flow, block: Block, uses: &[u16], selected: &[Bypass],
) -> Option<Bypass> {
    use cranelift_codegen::ir::condcodes::IntCC;
    let d = &f.dfg;
    let term = f.layout.last_inst(block)?;
    let Data::Brif { arg, blocks: [body, exit], .. } = d.insts[term] else { return None };
    let latch = body.block(&d.value_lists);
    if latch == block || [block, latch].contains(&exit.block(&d.value_lists))
        || !d.block_params(latch).is_empty() || flow.cfg.pred_iter(latch).count() != 1
    { return None; }
    let back = f.layout.last_inst(latch)?;
    let Data::Jump { destination, .. } = d.insts[back] else { return None };
    if destination.block(&d.value_lists) != block { return None; }
    let header = Header::incoming(f, flow, block, |b| b == latch)?;
    if header.inputs.len() != 2 { return None; }
    let seed = header.inputs.iter().find(|e| !e.latch)?;
    let edge = header.inputs.iter().find(|e| e.latch)?;
    let single = |v| {
        let v = d.resolve_aliases(v);
        let ValueDef::Result(i, 0) = d.value_def(v) else { return None };
        (uses[v.as_u32() as usize] == 1 && f.layout.inst_block(i) == Some(block)).then_some(i)
    };
    let test = single(arg)?;
    let cmp = if d.insts[test].opcode() == Op::Uextend {
        single(d.inst_args(test)[0])?
    } else { test };
    let Data::IntCompare { cond, args, .. } = d.insts[cmp] else { return None };
    let [a, b] = args.map(|v| d.resolve_aliases(v));
    let (low, high) = match cond {
        IntCC::UnsignedLessThan => (a, b),
        IntCC::UnsignedGreaterThan => (b, a),
        _ => return None,
    };
    let params = d.block_params(block);
    let slot = params.iter().enumerate().position(|(j, &v)| v != edge.values[j])?;
    let index = params[slot];
    let descending = index == high;
    let end = if descending { low } else if index == low { high } else { return None };
    let update = if descending { Op::Isub } else { Op::Iadd };
    if d.value_type(index) != I64 || index == end
        || params.iter().enumerate().any(|(j, &v)| j != slot && edge.values[j] != v)
        || !f.layout.block_insts(block).all(|i| [term, test, cmp].contains(&i) || d.insts[i].opcode() == Op::Iconst)
        || !f.layout.block_insts(latch).all(|i| i == back || matches!(d.insts[i].opcode(), Op::Iconst | Op::Iadd | Op::Isub))
    { return None; }
    let mut next = edge.values[slot];
    let mut step = 0u64;
    for _ in 0..4 {
        let ValueDef::Result(i, 0) = d.value_def(next) else { return None };
        if f.layout.inst_block(i) != Some(latch) || d.insts[i].opcode() != update { return None; }
        let [a, b] = d.inst_args(i) else { return None };
        step = step.checked_add(literal(f, *b)?)?;
        next = d.resolve_aliases(*a);
        if next == index {
            if step == 0 { return None; }
            let limit = if descending { None } else { strip_limit(f, end, step) };
            // The last step may overshoot by up to step - 1. Prove
            // termination before discarding even an unobserved cursor.
            if step > 1 && limit.is_none() && !literal(f, end).is_some_and(|n| {
                if descending { n >= step - 1 } else { n <= u64::MAX - (step - 1) }
            }) { return None; }

            // With no observer beyond the test and update, the seed
            // is irrelevant. Unit loops compute max(seed, end) when
            // ascending and min(seed, end) when descending, including
            // zero trips. A strip bounded by end preserves the maximum.
            // A downstream minimum cannot absorb an ascending strip.
            // Preserve the exact cursor for all descending consumers.
            let consumers = selected.iter().filter(|e| !e.descending && e.step == 1 && e.seed == index);
            let other = uses[index.as_u32() as usize] as usize != 2 + consumers.clone().count();
            let mut bounds = consumers.filter_map(|e| e.observed_above);
            let bound = bounds.next();
            let mut plan = Bypass { term, exit, seed: seed.values[slot], observed_above: bound, descending, step, extremum: None };
            if other || bound.is_some_and(|n| limit != Some(n) || bounds.any(|b| b != n)) {
                if !step.is_power_of_two() { return None; }
                plan.extremum = Some((cmp, index, end));
                plan.observed_above = Some(end);
            }
            return Some(plan);
        }
    }
    None
}

pub(super) fn finite(
    f: &mut Function, flow: &Flow, uses: &[u16],
    branches: &mut Vec<(Inst, cranelift_codegen::ir::BlockCall)>,
) {
    use cranelift_codegen::{cursor::{Cursor, FuncCursor}, ir::InstBuilder};
    let mut selected = Vec::new();
    for &block in flow.domtree.cfg_postorder() {
        if let Some(plan) = empty_loop(f, flow, block, uses, &selected) {
            selected.push(plan);
            if selected.len() == 8 { break; }
        }
    }
    // Collect before creating values outside the original use table.
    // The header contains only constants before the comparison, so
    // this definition dominates all original uses of the cursor.
    for plan in selected {
        if let Some((cmp, index, end)) = plan.extremum {
            let start = f.dfg.replace_block_param(index, I64);
            let mut cursor = FuncCursor::new(f).at_inst(cmp);
            let result = if plan.descending {
                cursor.ins().umin(start, end)
            } else {
                cursor.ins().umax(start, end)
            };
            // Round the extremum to the first reachable cursor in the
            // seed's residue class. Modular differences give the exact
            // low bits even at zero trips, where the correction is zero.
            let result = if plan.step == 1 {
                result
            } else if plan.descending {
                let diff = cursor.ins().isub(result, start);
                let extra = cursor.ins().band_imm_s(diff, (plan.step - 1) as i64);
                cursor.ins().isub(result, extra)
            } else {
                let diff = cursor.ins().isub(start, result);
                let extra = cursor.ins().band_imm_s(diff, (plan.step - 1) as i64);
                cursor.ins().iadd(result, extra)
            };
            f.dfg.change_to_alias(index, result);
        }
        branches.push((plan.term, plan.exit));
    }
}

fn same(f: &Function, x: Value, y: Value) -> bool {
    let literal = |v| literal(f, v);
    x == y || literal(x).is_some_and(|n| literal(y) == Some(n))
}

// The low word is identical for checked and wrapping arithmetic.
// Neither an overflow flag nor a trap is substituted.
fn update(f: &Function, v: Value, base: Value) -> Option<(bool, Value)> {
    let d = &f.dfg;
    let ValueDef::Result(i, 0) = d.value_def(v) else {
        return None;
    };
    let add = match d.insts[i].opcode() {
        Op::Iadd | Op::UaddOverflow | Op::SaddOverflow => true,
        Op::Isub | Op::UsubOverflow | Op::SsubOverflow => false,
        _ => return None,
    };
    let [x, y] = d.inst_args(i) else { return None };
    let (x, y) = (d.resolve_aliases(*x), d.resolve_aliases(*y));
    if x == base {
        Some((add, y))
    } else if add && y == base {
        Some((true, x))
    } else {
        None
    }
}

// Induction hypothesis for this pair only. Match integer result trees
// on the latch without replacing either evaluation or its overflow flag.
struct Updates<'a> {
    f: &'a Function,
    flow: &'a Flow,
    loops: &'a LoopAnalysis,
    lp: Loop,
}

// Recover a two-way value choice from a select or a simple diamond.
// Require a single common branch and exactly one incoming edge per arm.
// A loop header or an inner loop could refer to a different iteration.
fn choice(ctx: &Updates<'_>, value: Value) -> Option<(Value, [Value; 2])> {
    let d = &ctx.f.dfg;
    let (join, index) = match d.value_def(value) {
        ValueDef::Result(i, 0) if d.insts[i].opcode() == Op::Select => {
            let &[test, yes, no] = d.inst_args(i) else { return None };
            return Some((test, [yes, no]));
        }
        ValueDef::Param(block, index) if index < 12 => (block, index),
        _ => return None,
    };
    let header = ctx.loops.loop_header(ctx.lp);
    let local = |block| block != header && ctx.loops.innermost_loop(block) == Some(ctx.lp)
        && ctx.flow.domtree.block_dominates(header, block);
    if !local(join) {
        return None;
    }
    let mut incoming = ctx.flow.cfg.pred_iter(join);
    let edges = [incoming.next()?, incoming.next()?];
    if incoming.next().is_some() {
        return None;
    }
    let mut origin = None;
    let mut arms = [None; 2];
    for edge in edges {
        if !local(edge.block) || d.insts[edge.inst].opcode() != Op::Jump {
            return None;
        }
        let mut preds = ctx.flow.cfg.pred_iter(edge.block);
        let pred = preds.next()?;
        if preds.next().is_some() || !local(pred.block)
            || !ctx.flow.domtree.block_dominates(pred.block, join)
            || origin.is_some_and(|i| i != pred.inst)
        {
            return None;
        }
        origin = Some(pred.inst);
        let Data::Brif { blocks, .. } = d.insts[pred.inst] else { return None };
        let slot = blocks.iter().position(|b| b.block(&d.value_lists) == edge.block)?;
        let [call] = d.insts[edge.inst].branch_destination(&d.jump_tables, &d.exception_tables)
            else { return None };
        arms[slot] = Some(call.args(&d.value_lists).nth(index as usize)?.as_value()?);
    }
    let Data::Brif { arg, .. } = d.insts[origin?] else { return None };
    Some((arg, [arms[0]?, arms[1]?]))
}

// Match comparisons under the header equality hypothesis. A complement
// exchanges the arms. The underlying comparisons and traps stay in place.
fn reversed(
    ctx: &Updates<'_>, pair: Option<[Value; 2]>, x: Value, y: Value, depth: u8, fuel: &mut usize,
) -> Option<bool> {
    let d = &ctx.f.dfg;
    let strip = |v| {
        let v = d.resolve_aliases(v);
        if let ValueDef::Result(i, 0) = d.value_def(v)
            && let Data::Unary { opcode: Op::Uextend, arg } = d.insts[i]
        {
            return d.resolve_aliases(arg);
        }
        v
    };
    let (x, y) = (strip(x), strip(y));
    if x == y {
        return Some(false);
    }
    let compare = |v| {
        let ValueDef::Result(i, 0) = d.value_def(v) else { return None };
        let Data::IntCompare { cond, args, .. } = d.insts[i] else { return None };
        Some((cond, args))
    };
    let (cc, [a, b]) = compare(x)?;
    let (test, [c, e]) = compare(y)?;
    for (other, left, right) in [(test, c, e), (test.swap_args(), e, c)] {
        if (cc == other || cc == other.complement())
            && congruent(ctx, pair, a, left, depth, fuel)
            && congruent(ctx, pair, b, right, depth, fuel)
        {
            return Some(cc != other);
        }
    }
    None
}

fn congruent(ctx: &Updates<'_>, pair: Option<[Value; 2]>, x: Value, y: Value, depth: u8, fuel: &mut usize) -> bool {
    if *fuel == 0 {
        return false;
    }
    *fuel -= 1;
    let f = ctx.f;
    let d = &f.dfg;
    let [x, y] = [x, y].map(|v| d.resolve_aliases(v));
    if d.value_type(x) != I64 || d.value_type(y) != I64 {
        return false;
    }
    if same(f, x, y) || pair.is_some_and(|p| p.contains(&x) && p.contains(&y)) {
        return true;
    }
    if depth == 0 {
        return false;
    }
    // Separate branches may compute equal updates under equivalent
    // conditions. Same-join columns already have exact edge correlation.
    if !matches!((d.value_def(x), d.value_def(y)),
        (ValueDef::Param(a, _), ValueDef::Param(b, _)) if a == b)
        && let Some((test, [a, b])) = choice(ctx, x)
        && let Some((other, mut arms)) = choice(ctx, y)
        && let Some(swap) = reversed(ctx, pair, test, other, depth - 1, fuel)
    {
        if swap {
            arms.swap(0, 1);
        }
        return congruent(ctx, pair, a, arms[0], depth - 1, fuel)
            && congruent(ctx, pair, b, arms[1], depth - 1, fuel);
    }
    // Inlining introduces continuation parameters between a computation
    // and its latch. Follow all arms within this iteration only. Never
    // step through the header or a nested loop's carried parameters.
    for (v, other) in [(x, y), (y, x)] {
        let ValueDef::Param(block, index) = d.value_def(v) else { continue };
        if index >= 12 || block == ctx.loops.loop_header(ctx.lp)
            || ctx.loops.innermost_loop(block) != Some(ctx.lp)
            || !ctx.flow.domtree.block_dominates(ctx.loops.loop_header(ctx.lp), block)
        {
            continue;
        }
        // Two parameters of the same continuation always come from
        // the same edge. Compare the corresponding columns together,
        // including both destinations of a branch to the same block.
        let column = match d.value_def(other) {
            ValueDef::Param(owner, index) if owner == block && index < 12 => Some(index),
            _ => None,
        };
        let mut found = false;
        for pred in ctx.flow.cfg.pred_iter(block) {
            let data = &d.insts[pred.inst];
            if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                return false;
            }
            for call in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                if call.block(&d.value_lists) != block {
                    continue;
                }
                let Some(arg) = call.args(&d.value_lists).nth(index as usize).and_then(|a| a.as_value())
                    else { return false };
                let peer = if let Some(slot) = column {
                    let Some(peer) = call.args(&d.value_lists).nth(slot as usize).and_then(|a| a.as_value())
                        else { return false };
                    peer
                } else {
                    other
                };
                if !congruent(ctx, pair, arg, peer, depth - 1, fuel) {
                    return false;
                }
                found = true;
            }
        }
        return found;
    }
    let parts = |v| {
        let ValueDef::Result(i, 0) = d.value_def(v) else { return None };
        let Data::Binary { opcode, args } = d.insts[i] else { return None };
        let op = match opcode {
            Op::UaddOverflow | Op::SaddOverflow => Op::Iadd,
            Op::UsubOverflow | Op::SsubOverflow => Op::Isub,
            Op::UmulOverflow | Op::SmulOverflow => Op::Imul,
            Op::Iadd | Op::Isub | Op::Imul | Op::Band | Op::Bor | Op::Bxor => opcode,
            _ => return None,
        };
        Some((op, args))
    };
    let (Some((op, [a, b])), Some((other, [c, e]))) = (parts(x), parts(y)) else {
        return false;
    };
    if op != other {
        return false;
    }
    let mut equal = |u, v| congruent(ctx, pair, u, v, depth - 1, fuel);
    (equal(a, c) && equal(b, e)) || (op != Op::Isub && equal(a, e) && equal(b, c))
}

// A merged recurrence suggests reuse inside the loop. After committing
// header aliases, prove equality again without an induction hypothesis.
// A latch alone cannot justify replacing uses on earlier exit paths.
fn forward_join(
    ctx: &Updates<'_>, x: Value, y: Value, fuel: &mut usize,
) -> Option<(Header, usize, Value)> {
    let d = &ctx.f.dfg;
    let [x, y] = [x, y].map(|v| d.resolve_aliases(v));
    let (ValueDef::Param(a, i), ValueDef::Param(b, j)) = (d.value_def(x), d.value_def(y))
        else { return None };
    if a == b {
        return None;
    }
    let (join, slot, keep) = if ctx.flow.domtree.block_dominates(a, b) {
        (b, j, x)
    } else if ctx.flow.domtree.block_dominates(b, a) {
        (a, i, y)
    } else {
        return None;
    };
    choice(ctx, x)?;
    choice(ctx, y)?;
    if !congruent(ctx, None, x, y, 5, fuel) {
        return None;
    }
    let incoming = Header::incoming(ctx.f, ctx.flow, join, |_| false)?;
    Some((incoming, slot as usize, keep))
}

// Estimate placement value on a shallow arithmetic tree only. This
// never changes what can legally be evaluated before the loop.
fn costly(f: &Function, seed: Value, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    let d = &f.dfg;
    let ValueDef::Result(inst, 0) = d.value_def(d.resolve_aliases(seed)) else {
        return false;
    };
    match d.insts[inst].opcode() {
        Op::Imul | Op::Umulhi | Op::Udiv | Op::Urem => true,
        Op::Iadd | Op::Isub | Op::Ushr | Op::UaddOverflow | Op::UsubOverflow => {
            d.inst_args(inst).iter().any(|&v| costly(f, v, depth - 1))
        }
        _ => false,
    }
}

// Cranelift elaborates dominator children in order. Visiting a loop exit
// before its sibling body can end the hoisting scope early. Invert only
// the final test, keeping each argument list attached to its destination.
fn orient(
    f: &Function,
    h: &Header,
    loops: &LoopAnalysis,
    lp: Loop,
    forwarded: &[(usize, Value)],
) -> bool {
    let Some(i) = f.layout.last_inst(h.block) else {
        return false;
    };
    let d = &f.dfg;
    let Data::Brif { blocks, .. } = d.insts[i] else {
        return false;
    };
    if !loops.is_in_loop(blocks[0].block(&d.value_lists), lp)
        || loops.is_in_loop(blocks[1].block(&d.value_lists), lp)
    {
        return false;
    }
    if forwarded.iter().any(|&(_, seed)| costly(f, seed, 5)) {
        return true;
    }
    let Some(first) = h.inputs.iter().find(|e| !e.latch) else {
        return false;
    };
    d.block_params(h.block)
        .iter()
        .enumerate()
        .any(|(index, &param)| {
            let seed = first.values[index];
            let ValueDef::Result(inst, 0) = d.value_def(seed) else {
                return false;
            };
            matches!(d.insts[inst].opcode(), Op::Imul | Op::Fmul | Op::Fdiv)
                && h.inputs.iter().all(|edge| {
                    edge.values[index] == seed || (edge.latch && edge.values[index] == param)
                })
        })
}

pub(super) fn invert(f: &mut Function, i: Inst) -> bool {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, condcodes::IntCC},
    };
    if f.layout.inst_block(i).is_none() {
        return false;
    }
    let Data::Brif {
        arg,
        mut blocks,
        opcode,
    } = f.dfg.insts[i]
    else {
        return false;
    };
    blocks.swap(0, 1);
    let inverse = FuncCursor::new(f)
        .at_inst(i)
        .ins()
        .icmp_imm_u(IntCC::Equal, arg, 0);
    f.dfg.insts[i] = Data::Brif {
        arg: inverse,
        blocks,
        opcode,
    };
    true
}

pub(super) fn run(
    placement: bool,
    carried: bool,
    f: &mut Function,
    flow: &Flow,
    remaining: &mut usize,
    stats: &mut Counts,
) -> &'static str {
    macro_rules! record {
        ($($args:tt)*) => {
            if let Some(log) = &mut stats.sites {
                use std::fmt::Write as _;
                if !log.is_empty() { log.push(','); }
                write!(log, $($args)*).unwrap();
            }
        };
    }
    let n = f.dfg.num_insts();
    if n < 6 {
        return "tiny";
    }
    if n > 2048 || n > *remaining {
        return "budget";
    }
    *remaining -= n;
    stats.visits = n;
    if !f.layout.blocks().any(|b| {
        f.dfg.block_params(b).len() >= if carried { 1 } else { 2 }
            && flow
                .cfg
                .pred_iter(b)
                .any(|p| flow.domtree.block_dominates(b, p.block))
    }) {
        return "no-header";
    }
    let mut loops = LoopAnalysis::new();
    loops.compute(f, &flow.cfg, &flow.domtree);
    let mut fuel = 2048.min(*remaining);
    let mut check_frame = (1..=4).contains(&f.sized_stack_slots.len());
    for lp in loops.loops().take(32) {
        stats.headers += 1;
        // A nested call is a cost for its containing loops too. Do not
        // extend values through that call, even if its effects are known.
        if !stats.calls.is_empty() {
            let charge = stats.calls.len();
            if charge > fuel {
                return "budget";
            }
            fuel -= charge;
            *remaining -= charge;
            stats.visits += charge;
            if stats.calls.iter().any(|&b| loops.is_in_loop(b, lp)) {
                stats.declined += 1;
                record!("{}=crosses-call", loops.loop_header(lp));
                continue;
            }
        }
        let Some(header) = Header::discover(f, flow, &loops, lp) else {
            record!("{}=unsupported-header", loops.loop_header(lp));
            stats.declined += 1;
            continue;
        };
        let params = f.dfg.block_params(header.block);
        if params.len() == 1 && !carried {
            continue;
        }
        let cost = params.len() * (params.len() - 1) / 2 * header.inputs.len();
        if cost > fuel {
            record!("{}=budget", header.block);
            return "budget";
        }
        fuel -= cost;
        *remaining -= cost;
        stats.visits += cost;
        let allowance = if carried { fuel.min(256) } else { 0 };
        let mut tree_fuel = allowance;
        let ctx = Updates { f, flow, loops: &loops, lp };
        let mut pairs = Vec::new();
        let mut edits = Vec::new();
        for b in 1..params.len() {
            if f.dfg.value_type(params[b]) != I64 {
                continue;
            }
            for a in 0..b {
                if f.dfg.value_type(params[a]) == I64 && header.equivalent(&ctx, a, b, &mut tree_fuel) {
                    record!("{}:{}=recurrence({})", header.block, params[b], params[a]);
                    edits.push((b, params[a]));
                    if carried {
                        pairs.push((a, b));
                    }
                    break;
                }
            }
        }
        let spent = allowance - tree_fuel;
        fuel -= spent;
        *remaining -= spent;
        stats.visits += spent;
        let mut exposes_frame = false;
        if carried {
            let start = fuel.min(256);
            let mut available = start;
            let merged = edits.len();
            for slot in 0..params.len() {
                if edits[..merged].iter().any(|&(from, _)| from == slot) {
                    continue;
                }
                if let Some(seed) = header.invariant(f, flow, slot, &mut available) {
                    record!("{}:{}=invariant({seed})", header.block, params[slot]);
                    // An address carried unchanged around a loop looked like
                    // an escape to the earlier frame scan. After the edit its
                    // actual uses are visible. This only permits a fresh scan.
                    if check_frame && !exposes_frame
                        && let ValueDef::Result(i, 0) = f.dfg.value_def(seed)
                        && let Data::StackAddr { opcode: Op::StackAddr, stack_slot, .. } = f.dfg.insts[i]
                    {
                        let slot = &f.sized_stack_slots[stack_slot];
                        exposes_frame = slot.key.is_none() && slot.size <= 64;
                    }
                    edits.push((slot, seed));
                }
            }
            // Remove larger columns first. Recurrence aliases point only
            // to earlier parameters, which can themselves become seeds.
            if merged != 0 {
                edits.sort_unstable_by_key(|&(slot, _)| slot);
            }
            fuel -= start - available;
            *remaining -= start - available;
            stats.visits += start - available;
            stats.forwarded += edits.len() - merged;
        }
        if placement && orient(f, &header, &loops, lp, &edits) {
            record!("{}=propose-inversion", header.block);
            stats
                .oriented
                .push(f.layout.last_inst(header.block).unwrap());
        }
        if stats.strength && stats.strides < 8 && fuel != 0 {
            let start = fuel.min(128);
            let mut available = start;
            if let Some(inst) = stride::reduce(f, flow, &header, &edits, &mut available) {
                record!("{}=stride({inst})", header.block);
                stats.strides += 1;
            }
            let spent = start - available;
            fuel -= spent;
            *remaining -= spent;
            stats.visits += spent;
        }
        stats.merged += edits.len();
        header.apply(f, &edits);
        if exposes_frame {
            if header.room_for_fields(f, &loops, lp) {
                stats.exposed_frame = true;
            } else {
                // Promotion scans the whole frame. An unrelated outer
                // header must not override a short inner loop's refusal.
                stats.exposed_frame = false;
                check_frame = false;
                record!("{}=frame-pressure", header.block);
            }
        }
        // Only argument lists changed. Read current parameter indices on
        // every attempt and share the remaining comparison allowance.
        let start = fuel.min(tree_fuel);
        let mut available = start;
        for (a, b) in pairs {
            for edge in header.inputs.iter().filter(|e| e.latch) {
                if available == 0 {
                    break;
                }
                available -= 1;
                let ctx = Updates { f, flow, loops: &loops, lp };
                if let Some((join, slot, keep)) =
                    forward_join(&ctx, edge.values[a], edge.values[b], &mut available)
                {
                    record!("{}:{}=latch({keep})", join.block, f.dfg.block_params(join.block)[slot]);
                    join.apply(f, &[(slot, keep)]);
                    stats.joins += 1;
                    stats.merged += 1;
                }
            }
        }
        let spent = start - available;
        fuel -= spent;
        *remaining -= spent;
        stats.visits += spent;
    }
    if stats.merged + stats.strides > 0 {
        "applied"
    } else {
        "different-recurrences"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{AbiParam, InstBuilder, Signature, UserFuncName},
        isa::CallConv,
        settings,
    };

    #[test]
    fn bypass_requires_finite_cursor_and_empty_body() {
        use cranelift_codegen::ir::{TrapCode, condcodes::IntCC::*};
        for case in ["unit", "bounded", "wrap", "stalled", "live", "overshoot", "trap", "signed", "disabled", "down", "underflow", "wrong-way"] {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            sig.returns.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, latch, exit] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let n = f.dfg.append_block_param(entry, I64);
            let i = f.dfg.append_block_param(header, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I64, 0);
            let end = if matches!(case, "bounded" | "overshoot") { pos.ins().iconst(I64, -2) } else { n };
            pos.ins().jump(header, &[zero.into()]);
            pos.goto_bottom(header);
            let cc = match case {
                "signed" => SignedLessThan,
                "down" | "underflow" | "wrong-way" => UnsignedGreaterThan,
                _ => UnsignedLessThan,
            };
            let test = pos.ins().icmp(cc, i, end);
            let branch = pos.ins().brif(test, latch, &[], exit, &[]);
            pos.goto_bottom(latch);
            if case == "trap" {
                pos.ins().trapnz(i, TrapCode::unwrap_user(1));
            }
            pos.ins().iadd(i, n);
            let step = match case { "bounded" | "wrap" | "overshoot" | "underflow" => 2, "stalled" => 0, _ => 1 };
            let delta = pos.ins().iconst(I64, step);
            let next = if matches!(case, "down" | "underflow") {
                pos.ins().isub(i, delta)
            } else {
                pos.ins().iadd(i, delta)
            };
            pos.ins().jump(header, &[next.into()]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[if matches!(case, "live" | "overshoot" | "down") { i } else { n }]);
            let flow = Flow::new(&f);
            let mut stats = super::super::scalar::Counts { cycles: case != "disabled", ..Default::default() };
            let mut budget = 4096;
            super::super::scalar::run(&mut f, &flow, &mut stats, &mut budget, false, false);
            assert_eq!(f.dfg.insts[branch].opcode() == Op::Jump, matches!(case, "unit" | "bounded" | "live" | "down" | "overshoot"), "{case}");
            assert_eq!(f.layout.block_insts(header).any(|i| f.dfg.insts[i].opcode() == Op::Umax), matches!(case, "live" | "overshoot"));
            assert_eq!(f.layout.block_insts(header).any(|i| f.dfg.insts[i].opcode() == Op::Umin), case == "down");
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
        }
    }

    #[test]
    fn correlated_latch_requires_matching_arms_and_condition() {
        use cranelift_codegen::ir::condcodes::IntCC::*;
        for case in ["edges", "selects", "swapped", "different-test", "different-edge", "disabled",
                     "inverse", "reordered", "signed", "wrong-arms"] {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, latch] = std::array::from_fn(|_| {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                block
            });
            let seed = f.dfg.append_block_param(entry, I64);
            let a = f.dfg.append_block_param(header, I64);
            let b = f.dfg.append_block_param(header, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            pos.ins().jump(header, &[seed.into(), seed.into()]);
            pos.goto_bottom(header);
            let one = pos.ins().iconst(I64, 1);
            let x = pos.ins().iadd(a, one);
            let y = pos.ins().iadd(b, one);
            let u = pos.ins().isub(a, one);
            let v = pos.ins().isub(b, one);
            if matches!(case, "edges" | "different-edge" | "disabled") {
                let last = if case == "different-edge" { y } else { v };
                pos.ins().brif(a, latch, &[x.into(), y.into()], latch, &[u.into(), last.into()]);
                let p = f.dfg.append_block_param(latch, I64);
                let q = f.dfg.append_block_param(latch, I64);
                let mut pos = FuncCursor::new(&mut f).at_bottom(latch);
                pos.ins().jump(header, &[p.into(), q.into()]);
            } else {
                let test = if case == "different-test" { seed } else { a };
                let (y, v) = if case == "swapped" { (v, y) } else { (y, v) };
                let (condition, test, y, v) = match case {
                    "inverse" | "wrong-arms" | "reordered" | "signed" => {
                        let condition = pos.ins().icmp(UnsignedLessThan, a, one);
                        let test = match case {
                            "reordered" => pos.ins().icmp(UnsignedLessThanOrEqual, one, b),
                            "signed" => pos.ins().icmp(SignedGreaterThanOrEqual, b, one),
                            _ => pos.ins().icmp(UnsignedGreaterThanOrEqual, b, one),
                        };
                        if case == "wrong-arms" { (condition, test, y, v) }
                        else { (condition, test, v, y) }
                    }
                    _ => (a, test, y, v),
                };
                let p = pos.ins().select(condition, x, u);
                let q = pos.ins().select(test, y, v);
                pos.ins().jump(latch, &[]);
                pos.goto_bottom(latch);
                pos.ins().jump(header, &[p.into(), q.into()]);
            }
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            run(false, case != "disabled", &mut f, &flow, &mut 512, &mut counts);
            assert_eq!(f.dfg.resolve_aliases(b) == a, matches!(case, "edges" | "selects" | "inverse" | "reordered"), "{case}");
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
        }
    }

    #[test]
    fn carried_cycles_and_equal_counters_compose() {
        use cranelift_codegen::ir::types::F64;
        for case in ["stable", "different", "disabled", "update"] {
            let mut sig = Signature::new(CallConv::SystemV);
            for ty in [F64, F64] {
                sig.params.push(AbiParam::new(ty));
            }
            sig.returns.push(AbiParam::new(F64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, latch, exit] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let seed = f.dfg.append_block_param(entry, F64);
            let other = f.dfg.append_block_param(entry, F64);
            let [x, i, y, j] = [F64, I64, F64, I64].map(|ty| f.dfg.append_block_param(header, ty));
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I64, 0);
            let one = pos.ins().iconst(I64, 1);
            let alt = if case == "different" { other } else { seed };
            pos.ins()
                .jump(header, &[seed.into(), zero.into(), alt.into(), zero.into()]);
            pos.goto_bottom(header);
            pos.ins().brif(i, exit, &[], latch, &[]);
            pos.goto_bottom(latch);
            let a = pos.ins().iadd(i, one);
            let b = pos.ins().iadd(j, one);
            let next = if case == "update" {
                pos.ins().fadd(x, other)
            } else {
                x
            };
            pos.ins()
                .jump(header, &[y.into(), a.into(), next.into(), b.into()]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[x]);
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            let mut fuel = 512;
            run(
                false,
                case != "disabled",
                &mut f,
                &flow,
                &mut fuel,
                &mut counts,
            );
            assert_eq!(f.dfg.resolve_aliases(j), i);
            if case == "stable" {
                assert_eq!(counts.forwarded, 2);
                assert_eq!(f.dfg.block_params(header), &[i]);
                assert_eq!(f.dfg.resolve_aliases(x), seed);
                assert_eq!(f.dfg.resolve_aliases(y), seed);
            } else {
                assert_eq!(counts.forwarded, 0);
                assert_eq!(f.dfg.block_params(header), &[x, i, y]);
            }
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder()))
                .unwrap();
        }
    }

    #[test]
    fn forward_dominating_definitions_through_a_chain_of_joins() {
        let flags = settings::Flags::new(settings::builder());
        for case in ["same", "different", "budget", "ordinary"] {
            let mut f = Function::new();
            f.signature.params.resize(2, AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let [entry, first, arm, join] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let x = f.dfg.append_block_param(entry, I64);
            let y = f.dfg.append_block_param(entry, I64);
            let a = f.dfg.append_block_param(first, I64);
            let b = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let other = if case == "different" { y } else { x };
            pos.ins().brif(y, first, &[x.into()], first, &[other.into()]);
            pos.goto_bottom(first);
            pos.ins().brif(x, join, &[a.into()], arm, &[]);
            pos.goto_bottom(arm);
            let check = pos.ins().trapnz(y, cranelift_codegen::ir::TrapCode::INTEGER_OVERFLOW);
            pos.ins().jump(join, &[x.into()]);
            pos.goto_bottom(join);
            pos.ins().return_(&[b]);
            let initial = f.display().to_string();
            let flow = Flow::new(&f);
            let mut fuel = if case == "budget" { f.dfg.num_insts() + 1 } else { 128 };
            let mode = if case == "ordinary" { Columns::All } else { Columns::AfterInduction };
            let removed = merge_columns(&mut f, &flow, &mut fuel, None, None, mode).removed;
            assert_eq!(removed, if case == "same" { 2 } else { 0 }, "{case}");
            assert_eq!(f.layout.inst_block(check), Some(arm));
            if removed != 0 {
                assert_eq!(f.dfg.resolve_aliases(a), x);
                assert_eq!(f.dfg.resolve_aliases(b), x);
            } else {
                assert_eq!(f.display().to_string(), initial);
            }
            cranelift_codegen::verify_function(&f, &flags).unwrap();
        }
    }

    #[test]
    fn a_forwarded_address_still_requires_a_private_initialized_field() {
        use crate::compiler::native::inline::{Fields, captures};
        use cranelift_codegen::ir::{MemFlagsData, StackSlotData, StackSlotKind};
        let flags = settings::Flags::new(settings::builder());
        for case in ["private", "different", "escape", "bypass", "budget"] {
            let mut f = Function::new();
            f.signature.params.resize(2, AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let [entry, init, join] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let seed = f.dfg.append_block_param(entry, I64);
            let other = f.dfg.append_block_param(entry, I64);
            let address = f.dfg.append_block_param(join, I64);
            let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let ptr = c.ins().stack_addr(I64, slot, 0);
            if case == "bypass" {
                c.ins().brif(seed, init, &[], join, &[ptr.into()]);
            } else {
                c.ins().jump(init, &[]);
            }
            c.goto_bottom(init);
            c.ins().store(MemFlagsData::new(), seed, ptr, 0);
            let second = if case == "different" { other } else { ptr };
            c.ins().brif(seed, join, &[ptr.into()], join, &[second.into()]);
            c.goto_bottom(join);
            let word = c.ins().load(I64, MemFlagsData::new(), address, 0);
            c.ins().return_(&[if case == "escape" { address } else { word }]);
            assert_eq!(captures(&mut f, Fields::Typed, None), 0);
            let flow = Flow::new(&f);
            let mut fuel = if case == "budget" { f.dfg.num_insts() } else { 128 };
            let result = merge_columns(&mut f, &flow, &mut fuel, None, None, Columns::PrivateAddresses);
            assert_eq!(result.exposed_frame, !matches!(case, "different" | "budget"), "{case}");
            assert_eq!(result.removed, usize::from(result.exposed_frame));
            assert_eq!(captures(&mut f, Fields::Typed, None), usize::from(case == "private"), "{case}");
            cranelift_codegen::verify_function(&f, &flags).unwrap();
        }
    }

    #[test]
    fn columns_check_both_destinations_and_charge_before_editing() {
        for mode in ["equal", "different", "budget", "unused"] {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            sig.returns.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, join] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let x = f.dfg.append_block_param(entry, I64);
            let [a, b, c] = std::array::from_fn(|_| f.dfg.append_block_param(join, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I64, 0);
            let other = if mode == "different" { x } else { zero };
            pos.ins().brif(
                x,
                join,
                &[x.into(), x.into(), x.into()],
                join,
                &[zero.into(), other.into(), zero.into()],
            );
            pos.goto_bottom(join);
            let sum = pos.ins().iadd(b, c);
            pos.ins().return_(&[sum]);
            let flow = Flow::new(&f);
            let mut fuel = if mode == "budget" {
                f.dfg.num_insts()
            } else {
                256
            };
            let before = f.display().to_string();
            if mode == "unused" {
                // Running out of fuel partway through a branch cannot
                // detach the argument from only one of its two arms.
                let mut short = 2 * f.dfg.num_insts() + 1;
                assert_eq!(prune_forwarded(&mut f, &flow, &mut short), None);
                assert_eq!(short, 0);
                assert_eq!(f.display().to_string(), before);
                let mut copy = f.clone();
                let (charged, pruned) = prune_forwarded(&mut copy, &flow, &mut fuel).unwrap();
                assert_eq!((fuel + charged, pruned), (256, 1));
                let mut uses = vec![0u16; f.dfg.num_values()];
                for block in f.layout.blocks() {
                    for inst in f.layout.block_insts(block) {
                        for v in f.dfg.inst_values(inst) {
                            uses[v.as_u32() as usize] += 1;
                        }
                    }
                }
                assert_eq!(prune(&mut f, &flow, entry, &mut uses), 0);
                assert_eq!(prune(&mut f, &flow, join, &mut uses), 1);
                assert_eq!(f.dfg.block_params(join), &[b, c]);
                assert_eq!(uses[x.as_u32() as usize], 3);
                assert_eq!(uses[zero.as_u32() as usize], 2);
                assert_eq!(copy.display().to_string(), f.display().to_string());
                cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
                continue;
            }
            let removed = merge_columns(&mut f, &flow, &mut fuel, None, None, Columns::All).removed;
            match mode {
                "budget" => {
                    assert_eq!(removed, 0);
                    assert_eq!(before, f.display().to_string());
                }
                "different" => {
                    assert_eq!(removed, 1);
                    assert_eq!(f.dfg.block_params(join), &[a, b]);
                    assert_eq!(f.dfg.resolve_aliases(c), a);
                }
                _ => {
                    assert_eq!(removed, 2);
                    assert_eq!(f.dfg.block_params(join), &[a]);
                    assert_eq!(f.dfg.resolve_aliases(b), a);
                    assert_eq!(f.dfg.resolve_aliases(c), a);
                }
            }
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder()))
                .unwrap();
        }
    }

    #[test]
    fn both_arms_and_every_latch_must_preserve_equality() {
        for case in 0..9 {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, left, right] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let cond = f.dfg.append_block_param(entry, I64);
            let a = f.dfg.append_block_param(header, I64);
            let b = f.dfg.append_block_param(header, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I64, 0);
            let one = pos.ins().iconst(I64, 1);
            let seed = if case == 1 { one } else { zero };
            pos.ins().brif(
                cond,
                header,
                &[zero.into(), zero.into()],
                header,
                &[zero.into(), seed.into()],
            );
            let mut pos = FuncCursor::new(&mut f).at_bottom(header);
            pos.ins().brif(a, left, &[], right, &[]);
            for block in [left, right] {
                let mut pos = FuncCursor::new(&mut f).at_bottom(block);
                let x = pos.ins().iadd(a, one);
                let y = if case == 2 && block == right {
                    pos.ins().isub(b, one)
                } else {
                    pos.ins().iadd(one, b)
                };
                let (x, y) = if case >= 5 {
                    let (product, overflow) = pos.ins().umul_overflow(x, cond);
                    pos.ins().trapnz(overflow, cranelift_codegen::ir::TrapCode::unwrap_user(1));
                    let factor = if case == 6 && block == right { one } else { cond };
                    let other = pos.ins().imul(factor, y);
                    let lhs = pos.ins().isub(product, one);
                    let rhs = if case == 7 { pos.ins().isub(one, other) } else { pos.ins().isub(other, one) };
                    (lhs, rhs)
                } else {
                    (x, y)
                };
                pos.ins().jump(header, &[x.into(), y.into()]);
            }
            let flow = Flow::new(&f);
            let mut fuel = match case {
                3 => 0,
                4 => f.dfg.num_insts(),
                _ => 512,
            };
            let before = f.display().to_string();
            let mut stats = Counts::default();
            let status = run(true, case != 8, &mut f, &flow, &mut fuel, &mut stats);
            if case == 0 || case == 5 {
                if case == 5 {
                    assert_eq!(f.display().to_string().matches("trapnz").count(), 2);
                }
                assert_eq!(status, "applied");
                assert_eq!(f.dfg.block_params(header), &[a]);
                assert_eq!(f.dfg.resolve_aliases(b), a);
            } else {
                assert_eq!(before, f.display().to_string());
                if matches!(case, 3 | 4) {
                    assert_eq!(status, "budget");
                }
            }
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder()))
                .unwrap();
        }
    }

    #[test]
    fn sole_carried_select_requires_both_alternatives() {
        for case in ["stable", "different", "disabled", "budget"] {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, exit] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let n = f.dfg.append_block_param(entry, I64);
            let state = f.dfg.append_block_param(header, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let seed = pos.ins().imul(n, n);
            pos.ins().jump(header, &[seed.into()]);
            pos.goto_bottom(header);
            let other = if case == "different" { n } else { seed };
            let selected = pos.ins().select(n, state, other);
            let next = pos.ins().select(state, selected, seed);
            pos.ins().brif(n, header, &[next.into()], exit, &[]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[]);
            let flow = Flow::new(&f);
            let mut fuel = if case == "budget" { f.dfg.num_insts() + 3 } else { 512 };
            let mut counts = Counts::default();
            run(false, case != "disabled", &mut f, &flow, &mut fuel, &mut counts);
            assert_eq!(counts.forwarded, usize::from(case == "stable"), "{case}");
            assert_eq!(f.dfg.resolve_aliases(state), if case == "stable" { seed } else { state });
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder()))
                .unwrap();
        }
    }

    #[test]
    fn forwarded_invariants_require_all_paths_and_sufficient_fuel() {
        for case in ["stable", "changed", "other", "entry", "disabled", "fuel", "exit-call", "body-call"] {
            let mut sig = Signature::new(CallConv::SystemV);
            sig.params.push(AbiParam::new(I64));
            let mut f = Function::with_name_signature(UserFuncName::user(0, 0), sig);
            let [entry, header, fork, join, exit] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let n = f.dfg.append_block_param(entry, I64);
            let index = f.dfg.append_block_param(header, I64);
            let carried = f.dfg.append_block_param(header, I64);
            let copy = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I64, 0);
            let one = pos.ins().iconst(I64, 1);
            let seed = pos.ins().imul(n, n);
            let alt = if case == "entry" { one } else { seed };
            pos.ins().brif(
                n,
                header,
                &[zero.into(), seed.into()],
                header,
                &[zero.into(), alt.into()],
            );
            pos.goto_bottom(header);
            pos.ins().brif(index, exit, &[], fork, &[]);
            pos.goto_bottom(fork);
            let value = match case {
                "changed" => pos.ins().iadd(carried, one),
                "other" => index,
                _ => carried,
            };
            pos.ins()
                .brif(n, join, &[carried.into()], join, &[value.into()]);
            pos.goto_bottom(join);
            let step = pos.ins().iadd(index, one);
            pos.ins().jump(header, &[step.into(), copy.into()]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[]);
            let flow = Flow::new(&f);
            let mut fuel = if case == "fuel" {
                f.dfg.num_insts() + 5
            } else {
                512
            };
            let mut counts = Counts::default();
            match case {
                "exit-call" => counts.calls.push(exit),
                "body-call" => counts.calls.push(fork),
                _ => {}
            }
            run(
                false,
                case != "disabled",
                &mut f,
                &flow,
                &mut fuel,
                &mut counts,
            );
            let accepted = matches!(case, "stable" | "exit-call");
            assert_eq!(counts.merged, usize::from(accepted), "{case}");
            if accepted {
                assert_eq!(f.dfg.resolve_aliases(carried), seed);
            }
            cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder()))
                .unwrap();
        }
    }
}
