//! Form a full-width prefix after inlining, range elimination and carry
//! formation. The source loop still handles short inputs and the tail.
//! Copies execute sequentially, even when reads and writes overlap.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{
        Block, BlockArg, Function, Inst, InstBuilder, InstructionData as Data, Opcode as Op, Value,
        ValueDef, condcodes::IntCC, types::I64,
    },
};

mod chain;
mod digits;

const WIDTH: usize = 4;
const MAX_ARGS: usize = 12;
const MAX_BODY: usize = 36;

struct Plan {
    entry: Inst,
    test: Block,
    initial: Vec<Value>,
    index: usize,
    end: Value,
    body: Vec<Inst>,
    back: Vec<Value>,
}

fn constant(f: &Function, v: Value, want: i64) -> bool {
    let d = &f.dfg;
    matches!(d.value_def(d.resolve_aliases(v)), ValueDef::Result(i, 0)
        if matches!(d.insts[i], Data::UnaryImm { opcode: Op::Iconst, imm } if imm.bits() == want))
}

fn plan(f: &Function, test: Block) -> Option<Plan> {
    let d = &f.dfg;
    let params = d.block_params(test);
    if !(2..=MAX_ARGS).contains(&params.len()) {
        return None;
    }
    let first = f.layout.first_inst(test)?;
    let Data::IntCompare {
        opcode: Op::Icmp,
        cond: IntCC::UnsignedLessThan,
        args: [i, n],
    } = d.insts[first]
    else {
        return None;
    };
    let (i, n) = (d.resolve_aliases(i), d.resolve_aliases(n));
    if d.value_type(i) != I64 {
        return None;
    }
    let index = params.iter().position(|&v| v == i)?;
    let mut condition = d.first_result(first);
    let mut last = f.layout.next_inst(first)?;
    if let Data::Unary {
        opcode: Op::Uextend,
        arg,
    } = d.insts[last]
    {
        if d.resolve_aliases(arg) != condition {
            return None;
        }
        condition = d.first_result(last);
        last = f.layout.next_inst(last)?;
    }
    let Data::Brif {
        arg,
        blocks: [yes, no],
        ..
    } = d.insts[last]
    else {
        return None;
    };
    let lane = yes.block(&d.value_lists);
    if d.resolve_aliases(arg) != condition
        || lane == test
        || lane == no.block(&d.value_lists)
        || !d.block_params(lane).is_empty()
    {
        return None;
    }

    // Enter only from a direct jump with zero as the initial index. A
    // separate entry into the original header still uses the old loop.
    let from = f.layout.prev_block(test)?;
    if from == lane {
        return None;
    }
    let entry = f.layout.last_inst(from)?;
    let Data::Jump { destination, .. } = d.insts[entry] else {
        return None;
    };
    if destination.block(&d.value_lists) != test {
        return None;
    }
    let tail = f.layout.last_inst(lane)?;
    let Data::Jump {
        destination: repeat,
        ..
    } = d.insts[tail]
    else {
        return None;
    };
    if repeat.block(&d.value_lists) != test {
        return None;
    }
    let initial = destination
        .args(&d.value_lists)
        .map(|a| Some(d.resolve_aliases(a.as_value()?)))
        .collect::<Option<Vec<_>>>()?;
    let back = repeat
        .args(&d.value_lists)
        .map(|a| Some(d.resolve_aliases(a.as_value()?)))
        .collect::<Option<Vec<_>>>()?;
    if !constant(f, initial[index], 0) {
        return None;
    }
    let end = match params.iter().position(|&v| v == n) {
        Some(k) if back[k] == n => initial[k],
        Some(_) => return None,
        None => n,
    };
    let ValueDef::Result(step, 0) = d.value_def(back[index]) else {
        return None;
    };
    let Data::Binary {
        opcode: Op::Iadd,
        args: [x, one],
    } = d.insts[step]
    else {
        return None;
    };
    if f.layout.inst_block(step) != Some(lane) || d.resolve_aliases(x) != i || !constant(f, one, 1)
    {
        return None;
    }
    // Header instructions are skipped between copies. Only the parameters
    // may flow from there to the body or the next iteration.
    let header_result = |v| {
        matches!(d.value_def(d.resolve_aliases(v)), ValueDef::Result(inst, _)
        if f.layout.inst_block(inst) == Some(test))
    };
    if back.iter().copied().any(header_result) {
        return None;
    }
    let mut body = Vec::new();
    let (mut loads, mut stores, mut arithmetic) = (0, 0, false);
    for inst in f.layout.block_insts(lane).take_while(|&inst| inst != tail) {
        if body.len() == MAX_BODY || d.inst_args(inst).iter().copied().any(header_result) {
            return None;
        }
        match d.insts[inst].opcode() {
            Op::Load if d.value_type(d.first_result(inst)) == I64 => loads += 1,
            Op::Store if d.value_type(d.inst_args(inst)[0]) == I64 => stores += 1,
            Op::Umulhi | Op::Isplit | Op::Select => arithmetic = true,
            Op::Iconst
            | Op::Iadd
            | Op::Isub
            | Op::Imul
            | Op::Ishl
            | Op::Ushr
            | Op::Band
            | Op::Bor
            | Op::Bxor
            | Op::Icmp
            | Op::Uextend
            | Op::Iconcat
            | Op::Splat
            | Op::Insertlane
            | Op::Extractlane => {}
            _ => return None,
        }
        body.push(inst);
    }
    if !(1..=2).contains(&loads) || stores != 1 || !arithmetic {
        return None;
    }
    Some(Plan {
        entry,
        test,
        initial,
        index,
        end,
        body,
        back,
    })
}

// Reuse the first copy's address when a later memory operation
// indexes the same base with the group's induction variable. Compare
// the remapped SSA values, so a changing base never qualifies.
fn index_address(f: &Function, ptr: Value, index: Value) -> Option<Value> {
    let d = &f.dfg;
    let binary = |v, op| {
        let ValueDef::Result(i, 0) = d.value_def(d.resolve_aliases(v)) else {
            return None;
        };
        match d.insts[i] {
            Data::Binary { opcode, args } if opcode == op => {
                Some(args.map(|v| d.resolve_aliases(v)))
            }
            _ => None,
        }
    };
    let [base, scaled] = binary(ptr, Op::Iadd)?;
    let [i, shift] = binary(scaled, Op::Ishl)?;
    (i == index && constant(f, shift, 3)).then_some(base)
}

fn group_offset(
    f: &mut Function,
    inst: Inst,
    index: Value,
    lane: usize,
    first: &mut [Option<(Value, Value)>; 3],
) -> bool {
    let addr = match f.dfg.insts[inst] {
        Data::Load { arg, .. } | Data::Store { args: [_, arg], .. } => arg,
        _ => return false,
    };
    let Some(base) = index_address(f, addr, index) else {
        return false;
    };
    if lane == 0 {
        // plan admits at most two loads and one store.
        if let Some(slot) = first.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some((base, addr));
        }
        return false;
    }
    let Some(&(_, start)) = first.iter().flatten().find(|(root, _)| *root == base) else {
        return false;
    };
    // This is address arithmetic only. Leave the access, flags, original
    // source location and the order of all loads and stores unchanged.
    let (arg, offset) = match &mut f.dfg.insts[inst] {
        Data::Load { arg, offset, .. }
        | Data::Store {
            args: [_, arg],
            offset,
            ..
        } => (arg, offset),
        _ => unreachable!(),
    };
    let Some(delta) = i32::from(*offset).checked_add(8 * lane as i32) else {
        return false;
    };
    *arg = start;
    *offset = delta.into();
    true
}

fn copies(
    f: &mut Function,
    p: &Plan,
    offsets: bool,
    chain: Option<&chain::Chain>,
    fast: Block,
    args: &mut [Value],
    width: usize,
) -> usize {
    let mut map = Vec::with_capacity(p.initial.len() + p.body.len() * 2);
    let mut first = [None; 3];
    let mut folded = 0;
    for lane in 0..width {
        map.clear();
        map.extend(f.dfg.block_params(p.test).iter().copied().zip(args.iter().copied()));
        let resolve = |v, map: &[(Value, Value)]| {
            map.iter()
                .rev()
                .find(|pair| pair.0 == v)
                .map_or(v, |pair| pair.1)
        };
        let mut words = None;
        for &inst in &p.body {
            if let Some(c) = chain
                && c.replaces(inst)
            {
                let pair = *words.get_or_insert_with(|| c.emit(f, fast, &map));
                let value = if c.result == inst { pair.0 } else { pair.1 };
                map.push((f.dfg.first_result(inst), value));
                continue;
            }
            let copy = f.dfg.clone_inst(inst);
            f.set_srcloc(copy, f.srcloc(inst));
            for arg in 0..f.dfg.inst_args(copy).len() {
                let old = f.dfg.resolve_aliases(f.dfg.inst_args(copy)[arg]);
                f.dfg.inst_args_mut(copy)[arg] = resolve(old, &map);
            }
            if offsets && group_offset(f, copy, args[p.index], lane, &mut first) {
                folded += 1;
            }
            f.layout.append_inst(copy, fast);
            map.extend(
                f.dfg
                    .inst_results(inst)
                    .iter()
                    .copied()
                    .zip(f.dfg.inst_results(copy).iter().copied()),
            );
        }
        for (v, &back) in args.iter_mut().zip(&p.back) {
            *v = resolve(back, &map);
        }
    }
    folded
}

fn expand(
    f: &mut Function,
    p: Plan,
    offsets: bool,
    chain: Option<&chain::Chain>,
    width: usize,
) -> usize {
    let fast = f.dfg.make_block();
    f.layout.insert_block(fast, p.test);
    let params = f.dfg.block_params(p.test).to_vec();
    // Keep bases and other unchanged arguments outside the loop. Only
    // the induction variable and evolving state need new parameters.
    let mut args = p.initial.clone();
    let mut evolving = Vec::new();
    for (k, &param) in params.iter().enumerate() {
        if p.back[k] != param {
            evolving.push(k);
            let ty = f.dfg.value_type(param);
            args[k] = f.dfg.append_block_param(fast, ty);
        }
    }
    let carried = |values: &[Value]| {
        evolving
            .iter()
            .map(|&k| values[k].into())
            .collect::<Vec<BlockArg>>()
    };
    // Ordinarily floor(n / width) * width never exceeds n. For a
    // carry chain peel one limb and count down the remaining complete
    // groups with a non-flag-setting branch. If n is zero even the
    // wrapped difference is unused. Both paths leave the scalar tail.
    let countdown = chain.map(|_| f.dfg.append_block_param(fast, I64));
    let initial: Vec<BlockArg> = p.initial.iter().copied().map(Into::into).collect();
    let mut pos = FuncCursor::new(f).at_inst(p.entry);
    let mask = pos.ins().iconst(I64, -(width as i64));
    let stop = if chain.is_some() {
        let eligible = pos.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, p.end, width as i64);
        let first = pos.func.dfg.make_block();
        pos.func.layout.insert_block(first, fast);
        pos.ins().brif(eligible, first, &[], p.test, &initial);
        let mut args = p.initial.clone();
        copies(f, &p, false, chain, first, &mut args, 1);
        let mut entry = carried(&args);
        let mut pre = FuncCursor::new(f).at_bottom(first);
        let total = pre.ins().iadd_imm_s(p.end, -1);
        let stop = pre.ins().band(total, mask);
        entry.push(stop.into());
        pre.ins().jump(fast, &entry);
        stop
    } else {
        let stop = pos.ins().band(p.end, mask);
        pos.ins().brif(stop, fast, &carried(&p.initial), p.test, &initial);
        stop
    };
    f.layout.remove_inst(p.entry);
    let folded = copies(f, &p, offsets, chain, fast, &mut args, width);
    let mut pos = FuncCursor::new(f).at_bottom(fast);
    let mut back = carried(&args);
    let more = if let Some(left) = countdown {
        let more = pos.ins().iadd_imm_s(left, -(width as i64));
        back.push(more.into());
        more
    } else {
        pos.ins().icmp(IntCC::UnsignedLessThan, args[p.index], stop)
    };
    let next: Vec<BlockArg> = args.into_iter().map(Into::into).collect();
    pos.ins().brif(more, fast, &back, p.test, &next);
    folded
}

pub(super) fn run(
    f: &mut Function,
    budget: &mut usize,
    expansion: &mut usize,
    offsets: bool,
    chains: bool,
    mut sites: Option<&mut String>,
) -> (&'static str, usize, usize) {
    let size = f.dfg.num_insts();
    if !(10..=2048).contains(&size) || f.dfg.num_blocks() < 4 {
        return ("size", 0, 0);
    }
    if size > *budget {
        return ("budget", 0, 0);
    }
    *budget -= size;
    let mut room = (*expansion).min(384);
    let mut count = 0;
    let mut digits = 0;
    let mut block = f.layout.entry_block();
    while let Some(b) = block {
        block = f.layout.next_block(b);
        let Some(p) = plan(f, b) else {
            if room >= digits::GROWTH && let Some(p) = digits::plan(f, b, budget) {
                let op = p.apply(f);
                digits += 1;
                room -= digits::GROWTH;
                *expansion -= digits::GROWTH;
                if let Some(out) = sites.as_deref_mut() {
                    use std::fmt::Write as _;
                    if !out.is_empty() {
                        out.push(',');
                    }
                    write!(out, "{b}+{op}").unwrap();
                }
            }
            continue;
        };
        let mut chain = chains.then(|| chain::Chain::find(f, &p)).flatten();
        // With a single read and a high product, ARM64 can keep
        // the intermediate carries in flags across the entire group.
        let product = chains && offsets && chain.is_none() && p.body.len() <= 24
            && p.body.iter().any(|&inst| f.dfg.insts[inst].opcode() == Op::Umulhi)
            && p.body.iter().any(|&inst| f.dfg.insts[inst].opcode() == Op::Isplit)
            && f.dfg.block_params(b).iter().zip(&p.back).filter(|(x, y)| x != y).count() <= 2
            && p.body.iter().filter(|&&inst| f.dfg.insts[inst].opcode() == Op::Load).count() == 1;
        let width = if product && p.body.len() * 8 + 5 <= room { 8 } else { WIDTH };
        let normal = p.body.len() * width + 5;
        // Substituting a result and a flag costs at most four extra
        // instructions per limb. Budget the peeled limb and its guard.
        let wide = (p.body.len() + 4) * (width + 1) + 8;
        if wide > room {
            chain = None;
        }
        let growth = if chain.is_some() { wide } else { normal };
        if growth > room {
            continue;
        }
        let folded = expand(f, p, offsets, chain.as_ref(), width);
        if let Some(out) = sites.as_deref_mut() {
            use std::fmt::Write as _;
            if !out.is_empty() {
                out.push(',');
            }
            write!(out, "{b}x{width}").unwrap();
            if let Some(c) = chain {
                out.push_str(if c.add { "+carry" } else { "+borrow" });
            }
            if folded > 0 {
                write!(out, "+offsets={folded}").unwrap();
            }
        }
        room -= growth;
        *expansion -= growth;
        count += 1;
    }
    (if count + digits > 0 { "applied" } else { "no-match" }, count, digits)
}

#[test]
fn offsets_require_the_same_base_and_room_in_the_displacement() {
    use cranelift_codegen::ir::MemFlagsData;
    let mut f = Function::new();
    let block = f.dfg.make_block();
    f.layout.append_block(block);
    let [a, b, i, j] = [(); 4].map(|_| f.dfg.append_block_param(block, I64));
    let mut first = [None; 3];
    let mut try_offset = |base, index, expected, lane, offset: i32| {
        let mut c = FuncCursor::new(&mut f).at_bottom(block);
        let shift = c.ins().iconst(I64, 3);
        let scaled = c.ins().ishl(index, shift);
        let addr = c.ins().iadd(base, scaled);
        let load = c.ins().load(I64, MemFlagsData::new(), addr, offset);
        let ValueDef::Result(inst, _) = f.dfg.value_def(load) else {
            unreachable!()
        };
        let changed = group_offset(&mut f, inst, expected, lane, &mut first);
        let Data::Load { offset, .. } = f.dfg.insts[inst] else {
            unreachable!()
        };
        (changed, i32::from(offset))
    };
    assert_eq!(try_offset(a, i, i, 0, 0), (false, 0));
    assert_eq!(try_offset(b, j, j, 1, 0), (false, 0));
    assert_eq!(try_offset(a, i, j, 1, 0), (false, 0));
    assert_eq!(try_offset(a, j, j, 1, i32::MAX), (false, i32::MAX));
    assert_eq!(try_offset(a, j, j, 1, -8), (true, 0));
}
