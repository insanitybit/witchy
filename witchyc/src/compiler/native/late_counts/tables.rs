//! Collapse a pure first-match walk of a small initialized word table.
//! Keep the original early-exit path, or compute a saved index directly.
//! A miss only advances a cursor by one. No ordering of table contents is
//! required. The comparison mask also handles multiple matches and ties.
use super::super::{alias::Flow, thresholds::Inputs};
use super::{
    Block, BlockArg, CondCode, Cursor, Data, FuncCursor, Function, I64, Inst, InstBuilder, IntCC,
    MemFlagsData, Op, Operand, Value, ValueDef, binary, branch, constant, jump, result,
};
use cranelift_codegen::ir::{
    Endianness,
    condcodes::FloatCC,
    types::{F64, F64X2, I8X16, I16X8, I32X4, I64X2},
};

// At most eight loads and comparisons, eight inversions, the packing
// tree, and one final cursor/answer selection, including new constants.
pub(in crate::compiler::native) const GROWTH: usize = 64;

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

#[derive(Clone, Copy)]
enum Relation {
    Integer(IntCC),
    Float(FloatCC, bool),
}

// Retain the original floating predicate, including its behavior on NaN.
// Negating a branch is a bitwise inversion of the comparison mask, since
// exchanging ordered predicates alone would change the unordered case.
fn test(f: &Function, lane: Block) -> Option<(Relation, [Value; 2], [Block; 2])> {
    let d = &f.dfg;
    let Data::Brif { arg, blocks, .. } = d.insts[f.layout.last_inst(lane)?] else {
        return None;
    };
    let (arg, inverted) = if let Some((cc, args, dest)) = branch(f, lane) {
        if !matches!(cc, IntCC::Equal | IntCC::NotEqual)
            || constant(f, args[1]) != Some(0)
            || !result(f, args[0])
                .is_some_and(|i| matches!(d.insts[i].opcode(), Op::Uextend | Op::Fcmp))
        {
            return (d.value_type(args[0]) == I64).then_some((Relation::Integer(cc), args, dest));
        }
        (args[0], cc == IntCC::Equal)
    } else {
        (arg, false)
    };
    let mut i = result(f, arg)?;
    if let Data::Unary {
        opcode: Op::Uextend,
        arg,
    } = d.insts[i]
    {
        i = result(f, arg)?;
    }
    let Data::FloatCompare {
        opcode: Op::Fcmp,
        cond,
        args,
    } = d.insts[i]
    else {
        return None;
    };
    if d.value_type(args[0]) != F64 {
        return None;
    }
    Some((
        Relation::Float(cond, inverted),
        args.map(|v| d.resolve_aliases(v)),
        blocks.map(|b| b.block(&d.value_lists)),
    ))
}

struct Plan {
    entry: Inst,
    initial: Vec<Value>,
    header: Block,
    exit: Exit,
    cursor: usize,
    end: Operand,
    needle: Operand,
    relation: Relation,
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
    inputs: &Inputs,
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
    let (mut relation, args, [yes, no]) = test(f, lane)?;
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
    let (load, key) = if let Some(inst) = read(args[1]) {
        (inst, args[0])
    } else {
        relation = match relation {
            Relation::Integer(cc) => Relation::Integer(cc.swap_args()),
            Relation::Float(cc, inverted) => Relation::Float(cc.swap_args(), inverted),
        };
        (read(args[0])?, args[1])
    };
    if hit != 0 {
        relation = match relation {
            Relation::Integer(cc) => Relation::Integer(cc.complement()),
            Relation::Float(cc, inverted) => Relation::Float(cc, !inverted),
        };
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
    let tables = match relation {
        Relation::Integer(_) => &inputs.words,
        Relation::Float(..) => &inputs.tables,
    };
    let &(_, length) = tables.iter().find(|(v, _)| d.resolve_aliases(*v) == root)?;
    if !(2..=u64::from(length.min(16))).contains(&limit) {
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
                            | Op::Fcmp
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

// Only the index of the lowest set lane is consumed. Keep as many
// bits per comparison as fit in one word. For nine or more lanes,
// shift each pair of bytes down four bits and take its low byte, so
// one little-endian word holds sixteen consecutive four-bit fields.
// On a miss, ctz(0) = 64 gives at least the full requested extent.
fn first_index(pos: &mut FuncCursor, flags: &mut [Value]) -> Value {
    let order = MemFlagsData::new().with_endianness(Endianness::Little);
    let (width, shift) = match flags.len() {
        1 => (I32X4, 5),
        2 => (I16X8, 4),
        3..=4 => (I8X16, 3),
        _ => (I8X16, 2),
    };
    let packed = super::super::body::scan::comparison_mask(pos, flags, width);
    let bytes = if shift == 2 {
        let pairs = pos.ins().bitcast(I16X8, order, packed);
        let shifted = pos.ins().ushr_imm_s(pairs, 4);
        let halves = pos.ins().bitcast(I8X16, order, shifted);
        let even = pos.func.dfg.immediates.push((0u8..32).step_by(2).collect());
        pos.ins().shuffle(halves, halves, even)
    } else {
        packed
    };
    let words = pos.ins().bitcast(I64X2, order, bytes);
    let word = pos.ins().extractlane(words, 0);
    let zeroes = pos.ins().ctz(word);
    pos.ins().ushr_imm_s(zeroes, shift)
}

fn emit(f: &mut Function, p: Plan) {
    let mut pos = FuncCursor::new(f).at_inst(p.entry);
    let end = value(&mut pos, p.end);
    let key = value(&mut pos, p.needle);
    let (scalar, vector) = match p.relation {
        Relation::Integer(_) => (I64, I64X2),
        Relation::Float(..) => (F64, F64X2),
    };
    let needle = pos.ins().splat(vector, key);
    let mut flags = Vec::with_capacity(8);
    for at in (0..p.count).step_by(2) {
        let offset = (at * 8) as i32;
        let pair = if at + 1 == p.count {
            let last = pos.ins().load(scalar, p.flags, p.base, offset);
            pos.ins().splat(vector, last)
        } else {
            pos.ins().load(vector, p.flags, p.base, offset)
        };
        flags.push(match p.relation {
            Relation::Integer(cc) => pos.ins().icmp(cc, needle, pair),
            Relation::Float(cc, inverted) => {
                let mask = pos.ins().fcmp(cc, needle, pair);
                if inverted { pos.ins().bnot(mask) } else { mask }
            }
        });
    }
    // Narrow only comparisons (zero or all ones), never operands.
    // Padding duplicates trailing lanes and is excluded by the final
    // unsigned test, including on a zero-length query.
    let first = first_index(&mut pos, &mut flags);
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
    inputs: &Inputs,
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
        .find_map(|h| plan(f, h, &flow, inputs, bounds))?;
    let site = (p.header, p.count);
    emit(f, p);
    Some(site)
}
