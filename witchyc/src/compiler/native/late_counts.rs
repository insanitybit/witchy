//! Recover unit-stride byte counts exposed by inlining. Match the loop's
//! SSA recurrence, including both "return total + 1" and "return 1" joins.
//! The scalar loop is retained as the fallback and remainder.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Block, BlockArg, Function, Inst, InstBuilder, InstructionData as Data, MemFlagsData,
        Opcode as Op, Value, ValueDef,
        condcodes::{CondCode, IntCC},
        types::{I8, I8X16, I64},
    },
};

const GROWTH: usize = 32;

pub(super) mod tables;

struct Count {
    entry: Inst,
    test: Block,
    initial: Vec<Value>,
    index: usize,
    total: usize,
    end: Value,
    base: Value,
    load: Inst,
    flags: MemFlagsData,
    relation: IntCC,
    needle: Operand,
}

enum Operand {
    Constant(i64),
    Invariant(Value),
}

pub(super) fn result(f: &Function, v: Value) -> Option<Inst> {
    match f.dfg.value_def(f.dfg.resolve_aliases(v)) {
        ValueDef::Result(i, 0) => Some(i),
        _ => None,
    }
}

pub(super) fn constant(f: &Function, v: Value) -> Option<i64> {
    match f.dfg.insts[result(f, v)?] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}

fn binary(f: &Function, v: Value, op: Op) -> Option<[Value; 2]> {
    match f.dfg.insts[result(f, v)?] {
        Data::Binary { opcode, args } if opcode == op => {
            Some(args.map(|x| f.dfg.resolve_aliases(x)))
        }
        _ => None,
    }
}

pub(super) fn jump(f: &Function, b: Block, target: Block) -> Option<Vec<Value>> {
    let d = &f.dfg;
    let Data::Jump { destination, .. } = d.insts[f.layout.last_inst(b)?] else {
        return None;
    };
    if destination.block(&d.value_lists) != target {
        return None;
    }
    destination
        .args(&d.value_lists)
        .map(|a| Some(d.resolve_aliases(a.as_value()?)))
        .collect()
}

fn comparison(f: &Function, arg: Value) -> Option<(IntCC, [Value; 2])> {
    let d = &f.dfg;
    let mut i = result(f, arg)?;
    if let Data::Unary {
        opcode: Op::Uextend,
        arg,
    } = d.insts[i]
    {
        i = result(f, arg)?;
    }
    let Data::IntCompare {
        opcode: Op::Icmp,
        cond,
        args,
    } = d.insts[i]
    else {
        return None;
    };
    Some((cond, args.map(|x| d.resolve_aliases(x))))
}

pub(super) fn branch(f: &Function, b: Block) -> Option<(IntCC, [Value; 2], [Block; 2])> {
    let d = &f.dfg;
    let Data::Brif { arg, blocks, .. } = d.insts[f.layout.last_inst(b)?] else {
        return None;
    };
    let (mut cond, mut args) = comparison(f, arg)?;
    // Branch placement may negate a comparison before swapping its
    // destinations. Keep the physical arm indices for the eventual edit.
    if matches!(cond, IntCC::Equal | IntCC::NotEqual)
        && constant(f, args[1]) == Some(0)
        && let Some((test, operands)) = comparison(f, args[0])
    {
        cond = if cond == IntCC::Equal { test.complement() } else { test };
        args = operands;
    }
    Some((cond, args, blocks.map(|x| x.block(&d.value_lists))))
}

// Only the selected update can trap. An already-proven addition is also
// admissible. No other access, callback, exit or checked operation is skipped.
fn pure(f: &Function, blocks: &[Block], load: Inst, update: Inst) -> bool {
    let d = &f.dfg;
    let overflow = d.inst_results(update).get(1).copied();
    for &b in blocks {
        for (n, i) in f.layout.block_insts(b).enumerate() {
            if n >= 24 {
                return false;
            }
            match d.insts[i].opcode() {
                Op::Jump | Op::Brif | Op::Iconst | Op::Iadd | Op::Ishl | Op::Uextend | Op::Icmp => {
                }
                Op::Load if i == load => {}
                Op::UaddOverflow if i == update => {}
                Op::Trapnz if Some(d.resolve_aliases(d.inst_args(i)[0])) == overflow => {}
                _ => return false,
            }
        }
    }
    true
}

// Find the checked addition and which branch contributes one. The join
// carries either the whole next accumulator or just the conditional delta.
fn increment(
    f: &Function,
    total: Value,
    next: Value,
    join: Value,
    arms: [Value; 2],
) -> Option<(Inst, bool)> {
    let (add, delta, invert) = if next == join {
        match arms {
            [sum, old] if old == total => (sum, None, false),
            [old, sum] if old == total => (sum, None, true),
            _ => return None,
        }
    } else {
        match arms.map(|v| constant(f, v)) {
            [Some(1), Some(0)] => (next, Some(join), false),
            [Some(0), Some(1)] => (next, Some(join), true),
            _ => return None,
        }
    };
    let [a, b] = binary(f, add, Op::UaddOverflow).or_else(|| binary(f, add, Op::Iadd))?;
    let other = if a == total {
        b
    } else if b == total {
        a
    } else {
        return None;
    };
    match delta {
        Some(v) if v == other => (),
        None if constant(f, other) == Some(1) => (),
        _ => return None,
    }
    Some((result(f, add)?, invert))
}

fn plan(f: &Function, test: Block) -> Option<Count> {
    let d = &f.dfg;
    let params = d.block_params(test);
    if !(2..=10).contains(&params.len()) {
        return None;
    }
    let (IntCC::UnsignedLessThan, [i, n], [lane, done]) = branch(f, test)? else {
        return None;
    };
    let index = params.iter().position(|&x| x == i)?;
    let (mut relation, mut operands, [yes, no]) = branch(f, lane)?;
    let Data::Jump { destination, .. } = d.insts[f.layout.last_inst(yes)?] else {
        return None;
    };
    let merge = destination.block(&d.value_lists);
    let [join] = *d.block_params(merge) else {
        return None;
    };
    let body = [test, lane, yes, no, merge];
    let from = f.layout.prev_block(test)?;
    if body.contains(&done)
        || body.contains(&from)
        || body.iter().enumerate().any(|(k, b)| body[..k].contains(b))
        || [lane, yes, no]
            .into_iter()
            .any(|b| !d.block_params(b).is_empty())
        || d.value_type(i) != I64
        || d.value_type(join) != I64
    {
        return None;
    }
    let initial = jump(f, from, test)?;
    let back = jump(f, merge, test)?;
    let [cursor, one] = binary(f, back[index], Op::Iadd)?;
    if cursor != i || constant(f, one) != Some(1) {
        return None;
    }
    let total = (0..params.len()).find(|&k| k != index && back[k] != params[k])?;
    if d.value_type(params[total]) != I64
        || (0..params.len()).any(|k| k != index && k != total && back[k] != params[k])
    {
        return None;
    }
    let entry = f.layout.last_inst(from)?;
    // An existing scan passes the cursor and total through an empty
    // landing block into its scalar tail. Never version that tail again.
    if f.layout.first_inst(from) == Some(entry)
        && from != f.layout.entry_block()?
        && [index, total]
            .iter()
            .all(|&k| d.block_params(from).contains(&initial[k]))
    {
        return None;
    }
    let arms = [jump(f, yes, merge)?[0], jump(f, no, merge)?[0]];
    let (update, invert) = increment(f, params[total], back[total], join, arms)?;
    if invert {
        relation = relation.complement();
    }
    if !matches!(
        relation,
        IntCC::Equal
            | IntCC::NotEqual
            | IntCC::UnsignedLessThan
            | IntCC::UnsignedLessThanOrEqual
            | IntCC::UnsignedGreaterThan
            | IntCC::UnsignedGreaterThanOrEqual
    ) {
        return None;
    }

    // Each use is reachable from this entry through just the test and
    // lane. A definition outside these blocks must dominate the jump.
    // For an invariant header column use the value on that edge.
    let invariant = |v| {
        if let Some(k) = params.iter().position(|&x| x == v) {
            return (back[k] == v).then_some(initial[k]);
        }
        let block = match d.value_def(v) {
            ValueDef::Param(b, _) => b,
            ValueDef::Result(inst, _) => f.layout.inst_block(inst)?,
            _ => return None,
        };
        (!body.contains(&block)).then_some(v)
    };
    let end = invariant(n)?;
    if constant(f, end).is_some_and(|limit| (limit as u64) < 16) {
        return None;
    }
    let byte = |v| {
        let Data::Unary {
            opcode: Op::Uextend,
            arg,
        } = d.insts[result(f, v)?]
        else {
            return None;
        };
        let load = result(f, arg)?;
        (d.value_type(arg) == I8 && f.layout.inst_block(load) == Some(lane)).then_some(load)
    };
    if byte(operands[0]).is_none() {
        operands.swap(0, 1);
        relation = relation.swap_args();
    }
    let load = byte(operands[0])?;
    let Data::Load {
        opcode: Op::Load,
        arg,
        offset,
        flags,
    } = d.insts[load]
    else {
        return None;
    };
    let flags = d.mem_flags[flags];
    if i32::from(offset) != 0
        || flags.with_alias_region(None) != MemFlagsData::new()
        || d.value_type(operands[1]) != I64
        || !pure(f, &body, load, update)
    {
        return None;
    }
    let [base, offset] = binary(f, arg, Op::Iadd)?;
    if offset != i {
        let [x, shift] = binary(f, offset, Op::Ishl)?;
        if x != i || constant(f, shift) != Some(0) {
            return None;
        }
    }
    let base = invariant(base)?;
    let needle = match constant(f, operands[1]) {
        Some(c @ 0..=255) => Operand::Constant(c),
        Some(_) => return None,
        None => Operand::Invariant(invariant(operands[1])?),
    };
    Some(Count {
        entry,
        test,
        initial,
        index,
        total,
        end,
        base,
        load,
        flags,
        relation,
        needle,
    })
}

fn emit(f: &mut Function, p: Count, lanes: bool) {
    let fast = f.dfg.make_block();
    f.layout.insert_block(fast, p.test);
    let i = f.dfg.append_block_param(fast, I64);
    let total = f.dfg.append_block_param(fast, I64);
    let start = p.initial[p.index];
    let seed = p.initial[p.total];
    let mut args: Vec<BlockArg> = p.initial.into_iter().map(Into::into).collect();
    let srcloc = f.srcloc(p.load);
    let mut pos = FuncCursor::new(f).at_inst(p.entry);
    // last = end - 16 is meaningful only after the first guard. The
    // second ensures that even a match at every remaining byte fits.
    let width = pos.ins().iconst(I64, 16);
    let last = pos.ins().isub(p.end, width);
    let long = pos
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, p.end, width);
    let fits = pos.ins().icmp(IntCC::UnsignedLessThanOrEqual, start, last);
    let size = pos.ins().isub(p.end, start);
    let room = pos.ins().bnot(seed);
    let safe = pos.ins().icmp(IntCC::UnsignedLessThanOrEqual, size, room);
    let mut ok = pos.ins().band(long, fits);
    ok = pos.ins().band(ok, safe);
    let byte = match p.needle {
        Operand::Constant(c) => pos.ins().iconst(I8, c),
        Operand::Invariant(v) => {
            let mask = pos.ins().iconst(I64, 255);
            let exact = pos.ins().icmp(IntCC::UnsignedLessThanOrEqual, v, mask);
            ok = pos.ins().band(ok, exact);
            pos.ins().ireduce(I8, v)
        }
    };
    let needle = pos.ins().splat(I8X16, byte);
    pos.ins()
        .brif(ok, fast, &[start.into(), seed.into()], p.test, &args);
    f.layout.remove_inst(p.entry);
    let mut pos = FuncCursor::new(f).at_bottom(fast).with_srcloc(srcloc);
    let address = pos.ins().iadd(p.base, i);
    let bytes = pos.ins().load(I8X16, p.flags, address, 0);
    let delta = super::body::scan::count_matches(&mut pos, lanes, bytes, p.relation, needle);
    let sum = pos.ins().iadd(total, delta);
    let next = pos.ins().iadd(i, width);
    let more = pos.ins().icmp(IntCC::UnsignedLessThanOrEqual, next, last);
    args[p.index] = next.into();
    args[p.total] = sum.into();
    pos.ins()
        .brif(more, fast, &[next.into(), sum.into()], p.test, &args);
}

pub(super) fn run(
    f: &mut Function,
    budget: &mut usize,
    room: &mut usize,
    lanes: bool,
    mut sites: Option<&mut String>,
) -> (&'static str, usize) {
    let size = f.dfg.num_insts();
    if !(12..=2048).contains(&size) || f.dfg.num_blocks() < 7 {
        return ("size", 0);
    }
    if size > *budget || *room < GROWTH {
        return ("budget", 0);
    }
    *budget -= size;
    let mut changed = 0;
    let mut next = f.layout.entry_block();
    while let Some(b) = next {
        next = f.layout.next_block(b);
        let Some(p) = plan(f, b) else { continue };
        if let Some(s) = sites.as_deref_mut() {
            use std::fmt::Write;
            if !s.is_empty() {
                s.push(',');
            }
            write!(s, "{b}/{}x16", p.relation).unwrap();
        }
        emit(f, p, lanes);
        changed += 1;
        *room -= GROWTH;
        if changed == 4 || *room < GROWTH {
            break;
        }
    }
    (if changed > 0 { "applied" } else { "no-match" }, changed)
}
