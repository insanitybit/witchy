//! Collapse a pure first-match walk of a small initialized word table.
//! Keep the original early-exit path, or compute a saved index directly.
//! A miss only advances a cursor by one. No ordering of table contents is
//! required. The comparison mask also handles multiple matches and ties.
use super::super::alias::Flow;
use super::{
    Block, BlockArg, CondCode, Cursor, Data, FuncCursor, Function, I64, Inst, InstBuilder, IntCC,
    MemFlagsData, Op, Operand, Value, ValueDef, binary, branch, constant, jump, result,
};
use cranelift_codegen::ir::types::{I16, I64X2};

pub(in crate::compiler::native) const GROWTH: usize = 40;

enum Exit {
    Saved {
        pick: usize,
        done: usize,
        remove: [Block; 4],
    },
    Early {
        lane: Block,
        hit: usize,
        miss: Block,
    },
}
struct Plan {
    entry: Inst,
    initial: Vec<Value>,
    header: Block,
    exit: Exit,
    cursor: usize,
    end: Operand,
    needle: Operand,
    relation: IntCC,
    base: Value,
    count: usize,
    flags: MemFlagsData,
}

// Map one joined latch argument back to its value on each arm.
fn alternatives(f: &Function, merge: Block, arms: &[Vec<Value>; 2], v: Value) -> [Value; 2] {
    match f.dfg.value_def(v) {
        ValueDef::Param(b, k) if b == merge => [arms[0][k], arms[1][k]],
        _ => [v, v],
    }
}

fn plan(
    f: &Function,
    h: Block,
    flow: &Flow,
    tables: &[(Value, u32)],
    bounds: &[(Value, u64, u64)],
) -> Option<Plan> {
    let d = &f.dfg;
    let columns = d.block_params(h);
    if !(1..=20).contains(&columns.len()) || !flow.domtree.is_reachable(h) {
        return None;
    }
    let (cond, [a, b], dest) = branch(f, h)?;
    let (i, n, done) = match cond {
        IntCC::UnsignedLessThan => (a, b, 1),
        IntCC::UnsignedGreaterThan => (b, a, 1),
        IntCC::UnsignedGreaterThanOrEqual => (a, b, 0),
        IntCC::UnsignedLessThanOrEqual => (b, a, 0),
        _ => return None,
    };
    let (lane, out) = (dest[1 - done], dest[done]);
    if d.value_type(i) != I64 {
        return None;
    }
    let cursor = columns.iter().position(|&x| x == i)?;
    let (mut relation, args, [yes, no]) = branch(f, lane)?;
    let preds = |b| flow.cfg.pred_iter(b).map(|p| p.block);
    if [h, lane, yes, no].contains(&out)
        || h == lane
        || yes == no
        || [yes, no]
            .iter()
            .any(|&b| b == h || b == lane || !d.block_params(b).is_empty() || preds(b).count() != 1)
        || !d.block_params(lane).is_empty()
        || preds(lane).count() != 1
    {
        return None;
    }
    let step = |v| {
        let [index, one] = binary(f, v, Op::Iadd)?;
        (index == i && constant(f, one) == Some(1)).then_some(())
    };
    // Determine what must be evaluated for each miss. A direct exit
    // can have arbitrary effects. It will execute once on the first hit.
    let early = |miss| {
        let back = jump(f, miss, h)?;
        for (k, &col) in columns.iter().enumerate() {
            if k != cursor && back[k] != col {
                return None;
            }
        }
        step(back[cursor])?;
        Some(miss)
    };
    let (latch, hit, exit) = if let Some(miss) = early(no).or_else(|| early(yes)) {
        let hit = usize::from(miss == yes);
        (miss, hit, Exit::Early { lane, hit, miss })
    } else {
        let Data::Jump { destination, .. } = d.insts[f.layout.last_inst(yes)?] else {
            return None;
        };
        let merge = destination.block(&d.value_lists);
        if [h, lane, yes, no, out].contains(&merge)
            || d.block_params(merge).len() > 20
            || preds(merge).count() != 2
        {
            return None;
        }
        let back = jump(f, merge, h)?;
        let arms = [jump(f, yes, merge)?, jump(f, no, merge)?];
        let next = |v| alternatives(f, merge, &arms, v);
        let equals_end = |v| v == n || constant(f, v).is_some_and(|c| constant(f, n) == Some(c));
        let [x, y] = next(back[cursor]);
        let hit = if equals_end(x) {
            step(y)?;
            0
        } else if equals_end(y) {
            step(x)?;
            1
        } else {
            return None;
        };
        let mut picked = None;
        for (k, &col) in columns.iter().enumerate() {
            if k == cursor {
                continue;
            }
            let values = next(back[k]);
            if values == [col, col] {
                continue;
            }
            if values[hit] != i || values[1 - hit] != col || picked.replace(k).is_some() {
                return None;
            }
        }
        (
            merge,
            hit,
            Exit::Saved {
                pick: picked?,
                done,
                remove: [lane, yes, no, merge],
            },
        )
    };
    // Establish a single entry and enumerate every predecessor. Never
    // remove a block shared with an unrelated path or another loop.
    let mut before = preds(h).filter(|&b| b != latch);
    let from = before.next()?;
    if before.next().is_some()
        || !flow.domtree.is_reachable(from)
        || flow.domtree.block_dominates(h, from)
    {
        return None;
    }
    let initial = jump(f, from, h)?;
    if constant(f, initial[cursor]) != Some(0) {
        return None;
    }
    // The only changing columns are the cursor and the answer. Other
    // values used by the test or the load must dominate the entry edge.
    let entry = f.layout.last_inst(from)?;
    let incoming = |v| -> Option<Value> {
        if let Some(k) = columns.iter().position(|&x| x == v) {
            return (k != cursor && !matches!(exit,Exit::Saved{pick,..} if k==pick))
                .then_some(initial[k]);
        }
        let root = match d.value_def(v) {
            ValueDef::Param(b, _) => b,
            ValueDef::Result(inst, _) => f.layout.inst_block(inst)?,
            _ => return None,
        };
        flow.domtree.block_dominates(root, from).then_some(v)
    };
    let operand = |v| {
        constant(f, v)
            .map(Operand::Constant)
            .or_else(|| incoming(v).map(Operand::Invariant))
    };
    let end = operand(n)?;
    let limit = match end {
        Operand::Constant(c) => c as u64,
        Operand::Invariant(v) => {
            let v = flow.resolved(f, v);
            bounds
                .iter()
                .find(|(arg, _, _)| *arg == v)
                .map(|&(_, _, hi)| hi)
                .or_else(|| constant(f, v).map(|c| c as u64))?
        }
    };
    let read = |v| {
        let inst = result(f, v)?;
        (f.layout.inst_block(inst) == Some(lane) && d.insts[inst].opcode() == Op::Load)
            .then_some(inst)
    };
    if d.value_type(args[0]) != I64 {
        return None;
    }
    let (load, key) = if let Some(inst) = read(args[1]) {
        (inst, args[0])
    } else {
        relation = relation.swap_args();
        (read(args[0])?, args[1])
    };
    if hit != 0 {
        relation = relation.complement();
    }
    let needle = operand(key)?;
    let Data::Load {
        arg, offset, flags, ..
    } = d.insts[load]
    else {
        return None;
    };
    let flags = d.mem_flags[flags];
    if i32::from(offset) != 0 || flags.with_alias_region(None) != MemFlagsData::new() {
        return None;
    }
    let [base, scaled] = binary(f, arg, Op::Iadd)?;
    let [at, shift] = binary(f, scaled, Op::Ishl)?;
    if at != i || constant(f, shift) != Some(3) {
        return None;
    }
    let base = incoming(base)?;
    let root = flow.resolved(f, base);
    let &(_, length) = tables.iter().find(|(v, _)| d.resolve_aliases(*v) == root)?;
    if !(2..=u64::from(length)).contains(&limit) {
        return None;
    }
    // The original comparison may exit early. Eager reads are justified
    // by the full, immutable extent, never by the number of loop trips.
    let rest = &[lane, latch];
    let blocks: &[Block] = match &exit {
        Exit::Early { .. } => rest,
        Exit::Saved { remove, .. } => remove,
    };
    for b in std::iter::once(h).chain(blocks.iter().copied()) {
        for (k, inst) in f.layout.block_insts(b).enumerate() {
            if k >= 16
                || inst != load
                    && !matches!(
                        d.insts[inst].opcode(),
                        Op::Iconst
                            | Op::Icmp
                            | Op::Ishl
                            | Op::Iadd
                            | Op::Uextend
                            | Op::Jump
                            | Op::Brif
                    )
            {
                return None;
            }
        }
    }
    Some(Plan {
        entry,
        initial,
        header: h,
        exit,
        cursor,
        end,
        needle,
        relation,
        base,
        count: limit as usize,
        flags,
    })
}

fn value(pos: &mut FuncCursor, x: Operand) -> Value {
    match x {
        Operand::Invariant(v) => v,
        Operand::Constant(c) => pos.ins().iconst(I64, c),
    }
}

fn emit(f: &mut Function, p: Plan) {
    let mut pos = FuncCursor::new(f).at_inst(p.entry);
    let end = value(&mut pos, p.end);
    let key = value(&mut pos, p.needle);
    let needle = pos.ins().splat(I64X2, key);
    let mut flags = Vec::with_capacity(8);
    for at in (0..p.count).step_by(2) {
        let offset = (at * 8) as i32;
        let pair = if at + 1 == p.count {
            let last = pos.ins().load(I64, p.flags, p.base, offset);
            pos.ins().splat(I64X2, last)
        } else {
            pos.ins().load(I64X2, p.flags, p.base, offset)
        };
        flags.push(pos.ins().icmp(p.relation, needle, pair));
    }
    // Narrow only comparisons (zero or all ones), never operands.
    // Padding duplicates trailing lanes and is excluded by the final
    // unsigned test, including on a zero-length query.
    for _ in 0..3 {
        let n = flags.len();
        for k in (0..n).step_by(2) {
            flags[k / 2] = pos.ins().snarrow(flags[k], flags[(k + 1).min(n - 1)]);
        }
        flags.truncate(n.div_ceil(2));
    }
    // A zero mask yields 64, greater than any permitted bound.
    let bits = pos.ins().vhigh_bits(I16, flags[0]);
    let bits = pos.ins().uextend(I64, bits);
    let first = pos.ins().ctz(bits);
    // The split header continues to supply the original exit values
    // to downstream code. Only its incoming cursor and answer change.
    let mut values: Vec<BlockArg> = p.initial.iter().copied().map(Into::into).collect();
    let (branch, arm) = match p.exit {
        Exit::Early { lane, hit, .. } => {
            // Reuse the original hit block and its cleanup, including
            // any computation using the cursor or the loaded value.
            values[p.cursor] = pos.ins().umin(first, end).into();
            (lane, hit)
        }
        Exit::Saved { pick, done, .. } => {
            let found = pos.ins().icmp(IntCC::UnsignedLessThan, first, end);
            values[pick] = pos.ins().select(found, first, p.initial[pick]).into();
            values[p.cursor] = end.into();
            (p.header, done)
        }
    };
    let destination = pos.func.dfg.block_call(p.header, &values);
    pos.func.dfg.insts[p.entry] = Data::Jump {
        opcode: Op::Jump,
        destination,
    };
    let term = f.layout.last_inst(branch).unwrap();
    let Data::Brif { blocks, .. } = f.dfg.insts[term] else {
        unreachable!()
    };
    f.dfg.insts[term] = Data::Jump {
        opcode: Op::Jump,
        destination: blocks[arm],
    };
    match p.exit {
        Exit::Early { miss, .. } => f.layout.remove_block_and_insts(miss),
        Exit::Saved { remove, .. } => {
            for b in remove {
                f.layout.remove_block_and_insts(b);
            }
        }
    }
}

pub(in crate::compiler::native) fn run(
    f: &mut Function,
    tables: &[(Value, u32)],
    bounds: &[(Value, u64, u64)],
) -> Option<(Block, usize)> {
    let flow = Flow::with_joins(f, true);
    let p = f
        .layout
        .blocks()
        .filter(|&h| {
            !f.dfg.block_params(h).is_empty() && flow.cfg.pred_iter(h).take(2).count() == 2
        })
        .take(16)
        .find_map(|h| plan(f, h, &flow, tables, bounds))?;
    let site = (p.header, p.count);
    emit(f, p);
    Some(site)
}
