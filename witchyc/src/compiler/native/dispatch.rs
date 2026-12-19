//! Preserve jump tables while the optimizer needs the original case edges.
//! Once loop versioning and field promotion finish, select a packed value,
//! short sequence of unsigned ranges, or the original table.
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    flowgraph::ControlFlowGraph,
    ir::{
        Block, BlockArg, Function, Inst, InstBuilder, InstructionData as Data, Opcode as Op, Value, ValueDef,
        condcodes::IntCC, types::I64,
    },
};

// A direct chain of at most seven comparisons avoids the indirect
// jump and its indexed load. Larger dense dispatches keep their table.
const MAX_RANGES: usize = 7;
const MAX_TAGS: usize = 32;
const MAX_TABLES: usize = 32;
const MAX_BODY: usize = 8192;

fn constant(f: &Function, v: Value) -> Option<i64> {
    let ValueDef::Result(i, 0) = f.dfg.value_def(v) else {
        return None;
    };
    match f.dfg.insts[i] {
        Data::UnaryImm { opcode: Op::Iconst, imm } => Some(imm.bits()),
        _ => None,
    }
}

// Compare the entire outgoing tuple. Never bypass a load, store,
// checked operation, call or cleanup, even in an otherwise equal arm.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Exit {
    join: Option<Block>,
    words: [i64; 4],
    count: usize,
}

impl Exit {
    fn inspect(f: &Function, block: Block) -> Option<Self> {
        let d = &f.dfg;
        for (n, i) in f.layout.block_insts(block).enumerate() {
            let join = match d.insts[i] {
                Data::UnaryImm { opcode: Op::Iconst, .. } if n < 4 => continue,
                Data::MultiAry { opcode: Op::Return, .. } if f.signature.returns.len() <= 4 => None,
                Data::Jump { destination, .. } if destination.len(&d.value_lists) <= 4 => {
                    Some(destination.block(&d.value_lists))
                }
                _ => return None,
            };
            let mut exit = Self { join, words: [0; 4], count: 0 };
            for v in d.inst_values(i) {
                if d.value_type(v) != I64 {
                    return None;
                }
                exit.words[exit.count] = constant(f, v)?;
                exit.count += 1;
            }
            return Some(exit);
        }
        None
    }
}

// A small varying result lane can be selected from a single integer.
// Other lanes, for example a result tag, must be identical constants.
struct Packed {
    common: Exit,
    lane: usize,
    bits: usize,
    word: u64,
}

impl Packed {
    fn plan(exits: &[Option<Exit>]) -> Option<Self> {
        let mut common = (*exits.first()?)?;
        let mut varying = None;
        for exit in exits {
            let e = exit.as_ref()?;
            if common.join != e.join || common.count != e.count {
                return None;
            }
            for i in 0..common.count {
                if common.words[i] != e.words[i] {
                    if varying.is_some_and(|j| j != i) {
                        return None;
                    }
                    varying = Some(i);
                }
            }
        }
        let lane = varying?;
        let mut values = [0; MAX_TAGS];
        for (v, e) in values.iter_mut().zip(exits) {
            *v = e.as_ref()?.words[lane]
        }
        let values = &values[..exits.len()];
        let min = *values.iter().min()?;
        let max = *values.iter().max()?;
        let width = |v: u64| (u64::BITS - v.leading_zeros()) as usize;
        let base = if min >= 0 && width(max as u64) * values.len() <= 64 { 0 } else { min };
        let exact = width(max.abs_diff(base));
        if exact * values.len() > 64 {
            return None;
        }
        // Power-of-two widths let the backend use a shift for the index.
        let rounded = exact.next_power_of_two();
        let bits = if rounded * values.len() <= 64 { rounded } else { exact };
        let mut word = 0;
        for (n, &v) in values.iter().enumerate() {
            word |= v.abs_diff(base) << (n * bits);
        }
        common.words[lane] = base;
        Some(Self { common, lane, bits, word })
    }

    fn emit(&self, f: &mut Function, block: Block, tag: Value, len: usize, invalid: Block) {
        let valid = successor(f, block);
        branch_below(f, block, tag, len, valid, invalid);
        let ty = f.dfg.value_type(tag);
        let mut c = FuncCursor::new(f).at_bottom(valid);
        let idx = if ty == I64 { tag } else { c.ins().uextend(I64, tag) };
        let bits = c.ins().iconst(I64, self.bits as i64);
        let shift = c.ins().imul(idx, bits);
        let packed = c.ins().iconst(I64, self.word as i64);
        let shifted = c.ins().ushr(packed, shift);
        let mask = c.ins().iconst(I64, (1i64 << self.bits) - 1);
        let value = c.ins().band(shifted, mask);
        let mut args = [value; 4];
        for (i, v) in args[..self.common.count].iter_mut().enumerate() {
            let k = self.common.words[i];
            if i != self.lane {
                *v = c.ins().iconst(I64, k);
            } else if k != 0 {
                // This wrapping operation reconstructs an exact constant.
                let base = c.ins().iconst(I64, k);
                *v = c.ins().iadd(base, value);
            }
        }
        match self.common.join {
            Some(join) => c.ins().jump(join, &args.map(BlockArg::from)[..self.common.count]),
            None => c.ins().return_(&args[..self.common.count]),
        };
    }
}

// Switch lowering protects a 32-bit table index from truncating a
// 64-bit tag. A full-width unsigned comparison includes the default
// destination. It subsumes that guard only when the skipped path is
// exactly the narrowing step and both defaults agree.
fn wide_index(
    f: &Function,
    cfg: &ControlFlowGraph,
    block: Block,
    index: Value,
    invalid: Block,
) -> Option<(Inst, Value)> {
    let d = &f.dfg;
    let root = |v| d.resolve_aliases(v);
    let ValueDef::Result(reduce, 0) = d.value_def(root(index)) else {
        return None;
    };
    let Data::Unary { opcode: Op::Ireduce, arg: tag } = d.insts[reduce] else {
        return None;
    };
    if d.value_type(tag) != I64
        || f.layout.first_inst(block)? != reduce
        || f.layout.next_inst(reduce) != f.layout.last_inst(block)
        || !d.block_params(block).is_empty()
        || Some(block) == f.layout.entry_block()
    {
        return None;
    }
    let mut preds = cfg.pred_iter(block);
    let guard = preds.next()?.inst;
    if preds.next().is_some() {
        return None;
    }
    let Data::Brif { arg, blocks, .. } = d.insts[guard] else {
        return None;
    };
    if blocks.map(|e| e.block(&d.value_lists)) != [invalid, block] || invalid == block {
        return None;
    }
    let ValueDef::Result(test, 0) = d.value_def(root(arg)) else {
        return None;
    };
    let Data::IntCompare { cond: IntCC::UnsignedGreaterThan, args: [value, limit], .. } = d.insts[test] else {
        return None;
    };
    (root(value) == root(tag) && constant(f, limit) == Some(i64::from(u32::MAX))).then_some((guard, tag))
}

fn successor(f: &mut Function, after: Block) -> Block {
    let block = f.dfg.make_block();
    f.layout.insert_block_after(block, after);
    if f.layout.is_cold(after) {
        f.layout.set_cold(block);
    }
    block
}

fn branch_below(f: &mut Function, block: Block, tag: Value, limit: usize, yes: Block, no: Block) {
    let ty = f.dfg.value_type(tag);
    let mut c = FuncCursor::new(f).at_bottom(block);
    let bound = c.ins().iconst(ty, limit as i64);
    let low = c.ins().icmp(IntCC::UnsignedLessThan, tag, bound);
    c.ins().brif(low, yes, &[], no, &[]);
}

enum Choice {
    Ranges(Vec<(usize, Block)>),
    Packed(usize, Packed),
}

impl Choice {
    fn plan(f: &Function, targets: &[cranelift_codegen::ir::BlockCall]) -> Option<Self> {
        let mut exits = [None; MAX_TAGS];
        let mut ranges: Vec<(usize, Block)> = Vec::new();
        for (n, edge) in targets.iter().enumerate() {
            let dest = edge.block(&f.dfg.value_lists);
            exits[n] = Exit::inspect(f, dest);
            if let Some((limit, previous)) = ranges.last_mut()
                && (dest == *previous || exits[n].is_some() && exits[n] == exits[n - 1])
            {
                *limit = n + 1;
            } else {
                ranges.push((n + 1, dest));
            }
        }
        if ranges.len() > 2
            && let Some(pack) = Packed::plan(&exits[..targets.len()])
        {
            return Some(Self::Packed(targets.len(), pack));
        }
        (ranges.len() <= MAX_RANGES).then_some(Self::Ranges(ranges))
    }

    fn emit(self, f: &mut Function, mut block: Block, tag: Value, invalid: Block) {
        match self {
            Self::Packed(len, pack) => pack.emit(f, block, tag, len, invalid),
            Self::Ranges(ranges) => {
                let n = ranges.len();
                for (i, (limit, dest)) in ranges.into_iter().enumerate() {
                    let next = if i + 1 == n { invalid } else { successor(f, block) };
                    branch_below(f, block, tag, limit, dest, next);
                    block = next;
                }
            }
        }
    }
}

pub(super) fn run(
    f: &mut Function,
    budget: &mut usize,
    growth: &mut usize,
    mut detail: Option<&mut String>,
) -> (&'static str, usize) {
    let d = &f.dfg;
    let body = d.num_insts() + d.num_blocks();
    if body > MAX_BODY || d.jump_tables.len() > MAX_TABLES {
        return ("size", 0);
    }
    if body > *budget {
        return ("budget", 0);
    }
    *budget -= body;
    // A table may be referenced by more than one terminator. Charge
    // every use before building the predecessor map or planning edits.
    let mut tables = Vec::with_capacity(d.jump_tables.len());
    let mut edges = 0;
    for block in f.layout.blocks() {
        let Some(term) = f.layout.last_inst(block) else { continue };
        let Data::BranchTable { arg, table, .. } = d.insts[term] else { continue };
        edges += d.jump_tables[table].all_branches().len();
        if edges > MAX_BODY - body || tables.len() == MAX_TABLES {
            return ("size", 0);
        }
        tables.push((block, term, arg, table));
    }
    if edges > *budget {
        return ("budget", 0);
    }
    *budget -= edges;
    let mut cfg = None;
    let mut plans = Vec::new();
    let mut status = "table";
    for (block, term, arg, table) in tables {
        let cases = &d.jump_tables[table];
        let len = cases.as_slice().len();
        if !(2..=MAX_TAGS).contains(&len) {
            continue;
        }
        // Reserve the bounded exit inspection and tuple comparisons.
        let work = len * 16;
        if work > *budget {
            status = "budget";
            break;
        }
        *budget -= work;
        if cases.all_branches().iter().any(|e| e.len(&d.value_lists) != 0) {
            continue;
        }
        let Some(choice) = Choice::plan(f, cases.as_slice()) else {
            continue;
        };
        let extra = match &choice {
            Choice::Ranges(ranges) => ranges.len() * 3,
            Choice::Packed(..) => 16,
        };
        if extra > *growth {
            status = "growth";
            continue;
        }
        let invalid = cases.default_block().block(&d.value_lists);
        let wide = wide_index(f, cfg.get_or_insert_with(|| ControlFlowGraph::with_function(f)), block, arg, invalid);
        if let Some(log) = detail.as_deref_mut() {
            use std::fmt::Write;
            if !log.is_empty() {
                log.push(',')
            }
            let (kind, n) = match &choice {
                Choice::Ranges(r) => ("ranges", r.len()),
                Choice::Packed(_, p) => ("bits", p.bits),
            };
            write!(log, "{block}:tags={len}/{kind}={n}/wide={}", wide.is_some()).unwrap();
        }
        *growth -= extra;
        plans.push((block, term, arg, wide, invalid, choice));
    }
    let changed = plans.len();
    for (block, term, index, wide, invalid, choice) in plans {
        let tag = if let Some((guard, tag)) = wide {
            let destination = f.dfg.block_call(block, &[]);
            f.dfg.insts[guard] = Data::Jump { opcode: Op::Jump, destination };
            tag
        } else {
            index
        };
        f.layout.remove_inst(term);
        choice.emit(f, block, tag, invalid);
    }
    (if changed > 0 { "applied" } else { status }, changed)
}

#[cfg(test)]
mod tests;
