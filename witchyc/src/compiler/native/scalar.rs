//! Value numbering over admitted scalar operations. Only total integer
//! expressions can be discarded freely. A repeated load requires a
//! completed, still valid read. A checked operation stays checked whenever
//! its overflow flag is observed, including by a trap or block argument.
use super::{alias::Flow, reads};
use cranelift_codegen::ir::{
    self, Function, Inst, InstructionData as Data, Opcode as Op, Type, Value,
};
use std::collections::HashMap;

mod divisors;
mod relations;

#[derive(Default)]
pub(super) struct Counts {
    pub visits: usize,
    pub sites: Option<String>,
    pub reused: usize,
    pub folded: usize,
    pub dead: usize,
    pub removed_read: bool,
    pub read_reuse: bool,
    pub stack_reads: bool,
    pub branches: usize,
    pub repeated_checks: usize,
    pub sparse: bool,
    pub skipped: usize,
    pub joined: bool,
    pub quotient: bool,
    pub columns: bool,
    pub cycles: bool,
    pub projected_result: bool,
    pub prune: bool,
    pub pruned: usize,
    pub converged: bool,
    pub joins: Vec<ir::Block>,
    pub bitfacts: bool,
    pub rem_bounds: bool,
    pub comparisons: usize,
    pub intervals: bool,
    pub unrestricted: bool,
    pub deferred: usize,
    pub proven: usize,
    pub queries: usize,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Key {
    Constant(Type, i64),
    Stack(Type, ir::StackSlot, i32),
    Shift(Op, Value, Value),
    Passed(Op, Value),
    Convert(Op, Type, Value),
    Binary(Op, Value, Value),
    Compare(ir::condcodes::IntCC, Value, Value),
}

// Keep the latest definition on a miss, including a hit in a sibling
// block. Lookup and update share a probe even when the old definition
// does not dominate this use.
fn lookup_or_record(
    seen: &mut HashMap<Key, (ir::Block, Inst)>,
    flow: &Flow,
    key: Key,
    block: ir::Block,
    inst: Inst,
) -> Option<Inst> {
    use std::collections::hash_map::Entry;
    match seen.entry(key) {
        Entry::Occupied(mut e) => {
            let &(origin, old) = e.get();
            if origin == block || flow.domtree.block_dominates(origin, block) {
                return Some(old);
            }
            e.insert((block, inst));
        }
        Entry::Vacant(e) => {
            e.insert((block, inst));
        }
    }
    None
}

// Compare expressions through forwarded operands without rewriting
// their SSA uses. Range queries still see the original correlated edges.
fn forwarded_key(f: &Function, flow: &Flow, key: Key) -> Key {
    let root = |v| flow.resolved(f, v);
    match key {
        Key::Binary(op, a, b) => {
            let [mut x, mut y] = [a, b].map(root);
            if x > y && !matches!(op, Op::Isub | Op::UsubOverflow | Op::SsubOverflow) {
                std::mem::swap(&mut x, &mut y);
            }
            Key::Binary(op, x, y)
        }
        Key::Convert(op, ty, v) => Key::Convert(op, ty, root(v)),
        Key::Shift(op, value, amount) => Key::Shift(op, root(value), root(amount)),
        Key::Compare(cc, a, b) => {
            use ir::condcodes::CondCode;
            let (x, y) = (root(a), root(b));
            if x > y { Key::Compare(cc.swap_args(), y, x) } else { Key::Compare(cc, x, y) }
        }
        Key::Passed(op, v) => Key::Passed(op, root(v)),
        Key::Constant(..) | Key::Stack(..) => key,
    }
}

// Number address arithmetic before its users. A shift count has its
// own width and cannot trade places with the value, even across a join.
fn address_key(f: &Function, i: Inst) -> Option<Key> {
    let d = &f.dfg;
    let ty = d.value_type(d.first_result(i));
    match d.insts[i] {
        Data::StackAddr { opcode: Op::StackAddr, stack_slot, offset } =>
            Some(Key::Stack(ty, stack_slot, offset.into())),
        Data::Binary { opcode: op @ (Op::Ishl | Op::Ushr | Op::Sshr), args: [x, n] }
            if ty.is_int() && ty.bits() <= 64 =>
            Some(Key::Shift(op, d.resolve_aliases(x), d.resolve_aliases(n))),
        _ => None,
    }
}

fn key(f: &Function, i: Inst, checked: bool, conversions: bool) -> Option<Key> {
    let dfg = &f.dfg;
    if checked && let Data::Binary {
        opcode: op @ (Op::UaddOverflow | Op::SaddOverflow | Op::UsubOverflow
            | Op::SsubOverflow | Op::UmulOverflow | Op::SmulOverflow),
        args,
    } = dfg.insts[i] {
        let [mut a, mut b] = args.map(|v| dfg.resolve_aliases(v));
        let ty = dfg.value_type(a);
        if !ty.is_int() || ty.bits() > 64 {
            return None;
        }
        if a > b && !matches!(op, Op::UsubOverflow | Op::SsubOverflow) {
            std::mem::swap(&mut a, &mut b);
        }
        return Some(Key::Binary(op, a, b));
    }
    let [result] = dfg.inst_results(i) else {
        return None;
    };
    let ty = dfg.value_type(*result);
    if !ty.is_int() || ty.bits() > 64 {
        return None;
    }
    let resolve = |v| dfg.resolve_aliases(v);
    match dfg.insts[i] {
        Data::Unary { opcode: op @ (Op::Uextend | Op::Sextend | Op::Ireduce), arg }
            if conversions && dfg.value_type(arg).is_int() && dfg.value_type(arg).bits() <= 64 =>
        {
            Some(Key::Convert(op, ty, resolve(arg)))
        }
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => Some(Key::Constant(ty, imm.bits())),
        Data::Binary {
            opcode: op @ (Op::Iadd | Op::Isub | Op::Imul | Op::Band | Op::Bor | Op::Bxor),
            args,
        } => {
            let [mut a, mut b] = args.map(resolve);
            if a > b && op != Op::Isub {
                std::mem::swap(&mut a, &mut b)
            }
            Some(Key::Binary(op, a, b))
        }
        Data::IntCompare {
            opcode: Op::Icmp,
            cond,
            args,
        } => {
            let [a, b] = args.map(resolve);
            Some(Key::Compare(cond, a, b))
        }
        _ => None,
    }
}

// Compare evaluated scalar expressions without moving or removing
// their instructions, including checked traps.
// A client can supply proven replacements queued for later SSA repair.
// Apply them at each operand, without recursively chasing replacement chains.
pub(super) fn same_value(
    f: &Function, a: Value, b: Value, fuel: &mut usize, resolve: &impl Fn(Value) -> Value,
) -> bool {
    same_value_with_budget(f, a, b, fuel, &mut false, resolve)
}

pub(super) fn same_value_with_budget(
    f: &Function, a: Value, b: Value, fuel: &mut usize, refused: &mut bool,
    resolve: &impl Fn(Value) -> Value,
) -> bool {
    fn equal(
        f: &Function, a: Value, b: Value, depth: usize, fuel: &mut usize, refused: &mut bool,
        resolve: &impl Fn(Value) -> Value,
    ) -> bool {
        let (a, b) = (resolve(a), resolve(b));
        if a == b { return true; }
        if depth == 0 { return false; }
        if *fuel == 0 { *refused = true; return false; }
        *fuel -= 1;
        let d = &f.dfg;
        if d.value_type(a) != d.value_type(b) { return false; }
        let (ir::ValueDef::Result(x, 0), ir::ValueDef::Result(y, 0)) =
            (d.value_def(a), d.value_def(b)) else { return false };
        let (Some(left), Some(right)) = (key(f, x, true, true), key(f, y, true, true))
            else { return false };
        if left == right { return true; }
        let mut same = |x, y| equal(f, x, y, depth - 1, fuel, refused, resolve);
        match (left, right) {
            (Key::Convert(op, _, x), Key::Convert(other, _, y)) => op == other && same(x, y),
            (Key::Compare(cc, x, y), Key::Compare(other, u, v)) =>
                cc == other && same(x, u) && same(y, v),
            (Key::Binary(op, x, y), Key::Binary(other, u, v)) if op == other => {
                (same(x, u) && same(y, v))
                    || (!matches!(op, Op::Isub | Op::UsubOverflow | Op::SsubOverflow)
                        && same(x, v) && same(y, u))
            }
            _ => false,
        }
    }
    equal(f, a, b, 3, fuel, refused, resolve)
}

// Track executable destinations until the pending jumps commit. A block
// is dead only after ruling out every incoming edge. Unseen back edges
// and unfamiliar terminators stay live. Never use this for dominance.
#[derive(Default)]
struct Pending {
    dead: Vec<ir::Block>,
    taken: Vec<(Inst, usize)>,
}

impl Pending {
    fn arm(&self, inst: Inst) -> Option<usize> {
        self.taken.iter().find(|(i, _)| *i == inst).map(|(_, arm)| *arm)
    }

    // Query every executable arm, including duplicate destinations. A
    // missing argument or exhausted query discards the entire result.
    fn incoming_fact<T>(
        &self, f: &Function, flow: &Flow, v: Value, fuel: &mut usize,
        mut combine: impl FnMut(Option<T>, Value, &ir::BlockCall, &mut usize) -> Option<T>,
    ) -> Option<T> {
        let ir::ValueDef::Param(block, pos) = f.dfg.value_def(v) else { return None };
        if pos >= 16 || f.layout.entry_block() == Some(block) {
            return None;
        }
        let mut found = None;
        for edge in flow.cfg.pred_iter(block) {
            *fuel = fuel.checked_sub(1)?;
            if !flow.domtree.is_reachable(edge.block) || self.dead.contains(&edge.block) {
                continue;
            }
            let data = &f.dfg.insts[edge.inst];
            if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                return None;
            }
            let arm = self.arm(edge.inst);
            let dests = data.branch_destination(&f.dfg.jump_tables, &f.dfg.exception_tables);
            for (k, call) in dests.iter().enumerate() {
                if arm.is_some_and(|selected| selected != k) || call.block(&f.dfg.value_lists) != block {
                    continue;
                }
                let arg = call.args(&f.dfg.value_lists).nth(pos as usize)?.as_value()?;
                let arg = f.dfg.resolve_aliases(arg);
                found = Some(combine(found, arg, call, fuel)?);
            }
        }
        found
    }

    fn unique(&self, f: &Function, flow: &Flow, v: Value, fuel: &mut usize) -> Option<Value> {
        self.incoming_fact(f, flow, v, fuel, |prior, arg, _, _| {
            prior.is_none_or(|previous| previous == arg).then_some(arg)
        })
    }

    // Each incoming remainder has already checked its own divisor.
    // Match the divisor on that same arm, including duplicate targets.
    // A value selected by a different join cannot supply this evidence.
    fn joined_residue(
        &self, f: &Function, flow: &Flow, block: ir::Block, args: [Value; 2], fuel: &mut usize,
    ) -> Option<Value> {
        let d = &f.dfg;
        let [x, y] = args.map(|v| d.resolve_aliases(v));
        // The pair can be carried by a loop header and consumed in
        // its body. Check the defining join, including every latch.
        let ir::ValueDef::Param(join, _) = d.value_def(x) else { return None };
        if d.value_type(x) != ir::types::I64 || f.layout.entry_block() == Some(join)
            || (join != block && !flow.domtree.block_dominates(join, block))
        {
            return None;
        }
        let column = match d.value_def(y) {
            ir::ValueDef::Param(owner, pos) if owner == join && pos < 16 => Some(pos),
            ir::ValueDef::Param(owner, _) if Some(owner) == f.layout.entry_block() => None,
            _ => return None,
        };
        self.incoming_fact(f, flow, x, fuel, |_, arg, call, _| {
            let divisor = match column {
                Some(pos) => call.args(&d.value_lists).nth(pos as usize)?.as_value()?,
                None => y,
            };
            let ir::ValueDef::Result(source, 0) = d.value_def(flow.resolved(f, arg)) else {
                return None;
            };
            let Data::Binary { opcode: Op::Urem, args: [_, actual] } = d.insts[source] else {
                return None;
            };
            (flow.resolved(f, actual) == flow.resolved(f, divisor)).then_some(())
        })?;
        Some(x)
    }

    fn joined(&self, f: &Function, flow: &Flow, v: Value, fuel: &mut usize) -> Option<Bounds> {
        self.joined_path(f, flow, v, fuel, &mut [v; 4], 0)
    }

    fn joined_path(
        &self, f: &Function, flow: &Flow, v: Value, fuel: &mut usize, path: &mut [Value; 4], depth: usize,
    ) -> Option<Bounds> {
        // Inlined wrappers can forward a payload through several
        // consecutive block parameters. Follow only parameter copies.
        // A cycle or depth limit contributes the full unknown range.
        if depth == path.len() || path[..depth].contains(&v) {
            return None;
        }
        path[depth] = v;
        self.incoming_fact(f, flow, v, fuel, |prior: Option<Bounds>, arg, _, fuel| {
            let arg = range_root(f, flow, arg);
            let next = if matches!(f.dfg.value_def(arg), ir::ValueDef::Param(..)) {
                self.joined_path(f, flow, arg, fuel, path, depth + 1)
                    .or_else(|| bounds(f, arg, 4, fuel, None))?
            } else {
                bounds(f, arg, 4, fuel, None)?
            };
            Some(prior.map_or(next, |previous| previous.union(next)))
        })
    }

    fn exclude(&mut self, f: &Function, flow: &Flow, block: ir::Block) -> bool {
        if self.taken.is_empty() || self.dead.len() == 32 || f.layout.entry_block() == Some(block) {
            return false;
        }
        for edge in flow.cfg.pred_iter(block) {
            if self.dead.contains(&edge.block) || !flow.domtree.is_reachable(edge.block) {
                continue;
            }
            let Some(arm) = self.arm(edge.inst) else { return false; };
            let Data::Brif { blocks, .. } = f.dfg.insts[edge.inst] else { return false; };
            if blocks[arm].block(&f.dfg.value_lists) == block {
                return false;
            }
        }
        self.dead.push(block);
        true
    }
}

// Follow one column through all incoming edges, including both arms of
// the same branch. A cycle only forwards an existing seed. Every external
// input must pass the client's test and at least one seed must exist.
// Return None on budget exhaustion so guards can discard pending edits.
pub(super) fn all_seeds(
    f: &Function, cfg: &cranelift_codegen::flowgraph::ControlFlowGraph, value: Value,
    reachable: impl Fn(ir::Block) -> bool, mut charge: impl FnMut(Inst) -> bool,
    mut accepts: impl FnMut(Value) -> bool,
) -> Option<bool> {
    use ir::ValueDef;
    let d = &f.dfg;
    let mut pending = [value; 16];
    let (mut seen, mut len) = (0, 1);
    let mut edges = 0;
    let mut seeded = false;
    while seen < len {
        let ValueDef::Param(block, column) = d.value_def(pending[seen]) else { return Some(false) };
        if Some(block) == f.layout.entry_block() || column >= 64 { return Some(false) }
        seen += 1;
        let mut found = false;
        for edge in cfg.pred_iter(block) {
            if edges == 64 { return Some(false) }
            edges += 1;
            if !charge(edge.inst) { return None }
            if !reachable(edge.block) { continue }
            let data = &d.insts[edge.inst];
            if !matches!(data.opcode(), Op::Brif | Op::Jump) { return Some(false) }
            // Either arm may reach the join, with independent arguments.
            for dest in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                if dest.block(&d.value_lists) != block { continue }
                let Some(arg) = dest.args(&d.value_lists).nth(column).and_then(|arg| arg.as_value())
                    else { return Some(false) };
                let v = d.resolve_aliases(arg);
                found = true;
                match d.value_def(v) {
                    ValueDef::Result(..) if accepts(v) => seeded = true,
                    ValueDef::Param(..) => {
                        if pending[..len].contains(&v) { continue }
                        if len == pending.len() { return Some(false) }
                        pending[len] = v;
                        len += 1;
                    }
                    _ => return Some(false),
                }
            }
        }
        if !found { return Some(false) }
    }
    Some(seeded)
}

// Constants can cross a join even when the incoming definitions are
// distinct. Read every edge, including both arms targeting the same block.
// A back edge without a known value prevents the deduction.
fn incoming(f: &Function, flow: &Flow, block: ir::Block, known: &mut [Option<i64>], executable: bool, pending: &Pending, counts: &mut Counts) {
    let params = f.dfg.block_params(block);
    if params.is_empty() || params.len() > 16 {
        return;
    }
    let mut values = [None; 16];
    // Value numbering can make formerly distinct inputs identical without
    // editing any edges. Detect that case during the existing argument walk.
    // This is only a scheduling hint. Flow rechecks every incoming edge.
    let watch_inputs = counts.joined && !counts.converged && counts.reused != 0;
    let mut common = [None; 16];
    // A collision only schedules an exact all-edge comparison later.
    // Collect candidates during the existing incoming argument walk.
    let watch = counts.columns && counts.joins.len() < 16
        && (2..=12).contains(&params.len()) && counts.reused + counts.folded != 0;
    let mut candidate = false;
    let mut first = true;
    for edge in flow.cfg.pred_iter(block) {
        if executable && (!flow.domtree.is_reachable(edge.block) || pending.dead.contains(&edge.block)) {
            continue;
        }
        let data = &f.dfg.insts[edge.inst];
        if !matches!(data.opcode(), Op::Jump | Op::Brif) {
            return;
        }
        let arm = pending.arm(edge.inst);
        for (k, call) in data.branch_destination(&f.dfg.jump_tables, &f.dfg.exception_tables).iter().enumerate() {
            if arm.is_some_and(|selected| k != selected) { continue; }
            if call.block(&f.dfg.value_lists) != block {
                continue;
            }
            let mut seen = 0u64;
            for (index, (slot, arg)) in values.iter_mut().zip(call.args(&f.dfg.value_lists)).enumerate() {
                let value = arg.as_value().and_then(|v| {
                    let resolved = f.dfg.resolve_aliases(v);
                    if watch_inputs {
                        if first {
                            common[index] = Some(resolved);
                        } else if common[index] != Some(resolved) {
                            common[index] = None;
                        }
                    }
                    let id = resolved.as_u32() as usize;
                    if watch && !candidate {
                        let bit = 1u64 << (id % 64);
                        candidate = seen & bit != 0;
                        seen |= bit;
                    }
                    known[id]
                });
                if first {
                    *slot = value
                } else if *slot != value {
                    *slot = None
                }
            }
            first = false;
        }
    }
    if watch_inputs {
        counts.converged = params.iter().zip(common).any(|(&param, input)| {
            input.is_some_and(|v| v != param && flow.resolved(f, param) == param)
        });
    }
    if candidate {
        counts.joins.push(block);
    }
    for (&v, n) in params.iter().zip(values) {
        known[v.as_u32() as usize] = n;
    }
}

pub(super) fn compare(cc: ir::condcodes::IntCC, bits: u32, a: i64, b: i64) -> Option<bool> {
    use ir::condcodes::IntCC::*;
    if bits == 0 || bits > 64 {
        return None;
    }
    let shift = 64 - bits;
    let x = (a as u64) << shift;
    let y = (b as u64) << shift;
    let (sx, sy) = (x as i64, y as i64);
    Some(match cc {
        Equal => x == y,
        NotEqual => x != y,
        SignedLessThan => sx < sy,
        SignedLessThanOrEqual => sx <= sy,
        SignedGreaterThan => sx > sy,
        SignedGreaterThanOrEqual => sx >= sy,
        UnsignedLessThan => x < y,
        UnsignedLessThanOrEqual => x <= y,
        UnsignedGreaterThan => x > y,
        UnsignedGreaterThanOrEqual => x >= y,
    })
}

fn fold(f: &Function, k: Key, known: &[Option<i64>]) -> Option<i64> {
    let read = |v: Value| known[v.as_u32() as usize];
    if let Key::Convert(op, ty, arg) = k {
        let value = integer(f, known, arg)?;
        let converted = if op == Op::Sextend {
            let shift = 64 - f.dfg.value_type(arg).bits();
            (value << shift) >> shift
        } else {
            value
        };
        return Some(converted & (u64::MAX >> (64 - ty.bits())) as i64);
    }
    if let Key::Compare(cc, a, b) = k {
        return compare(cc, f.dfg.value_type(a).bits(), read(a)?, read(b)?).map(i64::from);
    }
    let Key::Binary(op, a, b) = k else {
        return None;
    };
    let (x, y) = (read(a)?, read(b)?);
    let n = match op {
        Op::Iadd => x.wrapping_add(y),
        Op::Isub => x.wrapping_sub(y),
        Op::Imul => x.wrapping_mul(y),
        Op::Band => x & y,
        Op::Bor => x | y,
        Op::Bxor => x ^ y,
        _ => return None,
    };
    let bits = f.dfg.value_type(a).bits();
    Some(if bits == 64 {
        n
    } else {
        n & ((1i64 << bits) - 1)
    })
}

// A range proof can remove a trap while leaving its producer in place.
// The low word of these CLIF operations is exactly the wrapping result.
// Check all uses before editing, even in unreachable blocks.
fn low_opcode(opcode: Op) -> Option<Op> {
    Some(match opcode {
        Op::UaddOverflow | Op::SaddOverflow => Op::Iadd,
        Op::UsubOverflow | Op::SsubOverflow => Op::Isub,
        Op::UmulOverflow | Op::SmulOverflow => Op::Imul,
        _ => return None,
    })
}

fn discard_unused_flag(f: &mut Function, i: Inst, uses: &[u16]) -> bool {
    let Data::Binary { opcode, args } = f.dfg.insts[i] else {
        return false;
    };
    let Some(opcode) = low_opcode(opcode) else { return false };
    let &[low, flag] = f.dfg.inst_results(i) else {
        return false;
    };
    if uses[flag.as_u32() as usize] != 0 {
        return false;
    }
    let ty = f.dfg.value_type(low);
    f.dfg.insts[i] = Data::Binary { opcode, args };
    f.dfg
        .make_inst_results_reusing(i, ty, std::iter::once(Some(low)));
    true
}

// CLIF immediates may have high bits set above the operand width.
fn integer(f: &Function, known: &[Option<i64>], v: Value) -> Option<i64> {
    let v = f.dfg.resolve_aliases(v);
    let ty = f.dfg.value_type(v);
    if !ty.is_int() || ty.bits() > 64 {
        return None;
    }
    let mask = u64::MAX >> (64 - ty.bits());
    Some(known[v.as_u32() as usize]? & mask as i64)
}

// Keep the mathematical result and the wrapped low word distinct. The
// full unsigned product fits u128, including MAX times MAX.
fn checked_constant(op: Op, bits: u32, x: u64, y: u64) -> (i64, bool) {
    let mask = u64::MAX >> (64 - bits);
    let (x, y) = (x & mask, y & mask);
    let (word, overflow) = match op {
        Op::UaddOverflow => (x.wrapping_add(y), x > mask - y),
        Op::UsubOverflow => (x.wrapping_sub(y), x < y),
        Op::UmulOverflow => {
            let product = u128::from(x) * u128::from(y);
            (product as u64, product > u128::from(mask))
        }
        _ => {
            let signed = |n: u64| i128::from(((n << (64 - bits)) as i64) >> (64 - bits));
            let (a, b) = (signed(x), signed(y));
            let result = match op {
                Op::SaddOverflow => a + b,
                Op::SsubOverflow => a - b,
                Op::SmulOverflow => a * b,
                _ => unreachable!(),
            };
            let bound = 1i128 << (bits - 1);
            (result as u64, result < -bound || result >= bound)
        }
    };
    ((word & mask) as i64, overflow)
}

// Preview a specialized callee without modifying the body. A checked
// operation has two constant outputs when both operands are known. Its
// trap is still executed in the inlined body, even for constant failure.
pub(super) fn preview(f: &Function, i: Inst, known: &mut [Option<i64>]) {
    let Some(k) = key(f, i, true, true) else { return };
    let d = &f.dfg;
    let index = |v: Value| v.as_u32() as usize;
    match d.inst_results(i) {
        &[v] => {
            let value = match k {
                Key::Constant(ty, x) => Some(x & (u64::MAX >> (64 - ty.bits())) as i64),
                _ => fold(f, k, known),
            };
            known[index(v)] = value;
        }
        &[lo, flag] if let Key::Binary(op, a, b) = k => {
            if let (Some(x), Some(y)) = (known[index(a)], known[index(b)]) {
                let (n, over) = checked_constant(op, d.value_type(lo).bits(), x as u64, y as u64);
                known[index(lo)] = Some(n);
                known[index(flag)] = Some(i64::from(over));
            }
        }
        _ => {}
    }
}

// Return an existing operand only when the low result is identical
// and any overflow flag is false. Operand evaluation stays in place.
fn identity(f: &Function, k: Key, known: &[Option<i64>], mut fuel: Option<&mut usize>) -> Option<Value> {
    if let Key::Shift(_, value, amount) = k {
        return (integer(f, known, amount)? == 0).then_some(value);
    }
    if let Key::Convert(Op::Ireduce, ty, wide) = k {
        let ir::ValueDef::Result(i, 0) = f.dfg.value_def(wide) else { return None };
        if let Data::Unary { opcode: Op::Uextend | Op::Sextend, arg } = f.dfg.insts[i]
            && f.dfg.value_type(arg) == ty
        {
            return Some(f.dfg.resolve_aliases(arg));
        }
        return None;
    }
    let Key::Binary(op, a, b) = k else { return None };
    if a == b && matches!(op, Op::Band | Op::Bor) {
        return Some(a);
    }
    for (constant, other) in [(b, a), (a, b)] {
        let Some(n) = integer(f, known, constant) else { continue };
        match op {
            Op::Iadd | Op::UaddOverflow | Op::SaddOverflow | Op::Bor | Op::Bxor
                if n == 0 => return Some(other),
            Op::Isub | Op::UsubOverflow | Op::SsubOverflow
                if constant == b && n == 0 => return Some(a),
            Op::Imul | Op::UmulOverflow | Op::SmulOverflow if n == 1 => return Some(other),
            Op::Imul | Op::UmulOverflow | Op::SmulOverflow | Op::Band
                if n == 0 => return Some(constant),
            Op::Band | Op::Bor if n as u64 == u64::MAX >> (64 - f.dfg.value_type(a).bits()) =>
                return Some(if op == Op::Band { other } else { constant }),
            // Keep low-bit boolean tests available for instruction selection.
            Op::Band if n == 1 && f.dfg.value_type(other).bits() == 8 => return None,
            Op::Band | Op::Bor => {
                // AND may only clear known zeros. OR may only set known ones.
                let bits = bounds(f, other, 5, fuel.as_deref_mut()?, None)?;
                let mask = n as u64 & (u64::MAX >> (64 - f.dfg.value_type(other).bits()));
                if (op == Op::Band && bits.possible & !mask == 0)
                    || (op == Op::Bor && mask & !bits.ones == 0)
                {
                    return Some(other);
                }
            }
            _ => {}
        }
    }
    None
}

fn remove_inputs(f: &Function, i: Inst, uses: &mut [u16]) {
    for v in f.dfg.inst_values(i) {
        uses[f.dfg.resolve_aliases(v).as_u32() as usize] -= 1;
    }
}

// Existing uses now resolve to the dominating definition. Keep demand
// on that definition until all consumers (including traps) are known.
fn reuse(f: &mut Function, i: Inst, old: Inst, uses: &mut [u16]) {
    remove_inputs(f, i, uses);
    for (&replaced, &kept) in f.dfg.inst_results(i).iter().zip(f.dfg.inst_results(old)) {
        let transferred = std::mem::take(&mut uses[replaced.as_u32() as usize]);
        uses[kept.as_u32() as usize] += transferred;
    }
    // A plain result can reuse just the low word of checked arithmetic.
    if f.dfg.inst_results(i).len() == 1 && f.dfg.inst_results(old).len() == 2 {
        let low = f.dfg.first_result(i);
        f.dfg.clear_results(i);
        let kept = f.dfg.first_result(old);
        f.dfg.change_to_alias(low, kept);
    } else {
        f.dfg.replace_with_aliases(i, old);
    }
    f.layout.remove_inst(i);
}

// A value is in [lo,hi], has every bit in ones set, and has no
// bits outside possible. All bounds are unsigned and width aware.
#[derive(Clone, Copy)]
struct Bounds {
    lo: u64,
    hi: u64,
    ones: u64,
    possible: u64,
}

// Each pair gives the mandatory and possible one bits. Carry into
// each bit is monotone in the lower input bits. Borrow reverses the
// left operand's order. Where both operand bits are fixed, agreement
// of the two extreme results therefore proves the result bit fixed.
// This describes only the low word and can never discharge a trap.
pub(super) fn sum_bits(
    (a, x): (u64, u64), (b, y): (u64, u64), subtract: bool,
) -> (u64, u64) {
    let (first, last) = if subtract {
        (a.wrapping_sub(y), x.wrapping_sub(b))
    } else {
        (a.wrapping_add(b), x.wrapping_add(y))
    };
    let varying = (a ^ x) | (b ^ y) | (first ^ last);
    (first & !varying, first | varying)
}

// For actual operands A and B, A*B - a*b = (A-a)*B + a*(B-b).
// Each difference has zeros below its first variable bit. Include
// the other factor's guaranteed trailing zeros before taking the meet.
// A constant power of two also preserves noncontiguous fixed bits.
pub(super) fn product_bits((a, x): (u64, u64), (b, y): (u64, u64)) -> (u64, u64) {
    if a == x && a.is_power_of_two() {
        return (b.wrapping_mul(a), y.wrapping_mul(a));
    }
    if b == y && b.is_power_of_two() {
        return (a.wrapping_mul(b), x.wrapping_mul(b));
    }
    let left = (a ^ x).trailing_zeros() + y.trailing_zeros();
    let right = (b ^ y).trailing_zeros() + x.trailing_zeros();
    let varying = u64::MAX.checked_shl(left.min(right)).unwrap_or(0);
    let value = a.wrapping_mul(b);
    (value & !varying, value | varying)
}

impl Bounds {
    fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
            ones: self.ones & other.ones,
            possible: self.possible | other.possible,
        }
    }

    fn bits(ones: u64, possible: u64) -> Self {
        Self {
            lo: ones,
            hi: possible,
            ones,
            possible,
        }
    }
    fn interval(lo: u64, hi: u64) -> Self {
        let mixed = u64::MAX.checked_shr((lo ^ hi).leading_zeros()).unwrap_or(0);
        Self {
            lo,
            hi,
            ones: lo & !mixed,
            possible: hi | mixed,
        }
    }
    fn arithmetic(self, other: Self, opcode: Op, mask: u64) -> Option<Self> {
        let (lo, hi) = match opcode {
            Op::Iadd | Op::UaddOverflow => (
                self.lo.checked_add(other.lo)?,
                self.hi.checked_add(other.hi)?,
            ),
            Op::Isub | Op::UsubOverflow => (
                self.lo.checked_sub(other.hi)?,
                self.hi.checked_sub(other.lo)?,
            ),
            Op::Imul | Op::UmulOverflow => (
                self.lo.checked_mul(other.lo)?,
                self.hi.checked_mul(other.hi)?,
            ),
            _ => return None,
        };
        (hi <= mask).then(|| Self::interval(lo, hi))
    }
}

fn operands(f: &Function, v: Value, op: Op) -> Option<[Value; 2]> {
    let ir::ValueDef::Result(i, 0) = f.dfg.value_def(f.dfg.resolve_aliases(v)) else {
        return None;
    };
    let Data::Binary { opcode, args } = f.dfg.insts[i] else {
        return None;
    };
    (opcode == op).then(|| args.map(|x| f.dfg.resolve_aliases(x)))
}

// Recover the unsigned remainder bound even after constant division
// lowering and inlining. Validate every operation against the lowering
// recipe on this SSA graph. Never rely on a stale result identity.
fn remainder_limit(f: &Function, dividend: Value, product: Value, fuel: &mut usize) -> Option<u64> {
    if f.dfg.value_type(dividend) != ir::types::I64 || *fuel < 12 {
        return None;
    }
    let [quotient, divisor] = operands(f, product, Op::Imul)?;
    *fuel -= 12;
    let literal = |v| {
        let ir::ValueDef::Result(i, 0) = f.dfg.value_def(v) else {
            return None;
        };
        let Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } = f.dfg.insts[i]
        else {
            return None;
        };
        Some(imm.bits() as u64)
    };
    let divisor = literal(divisor)?;
    if divisor == 0 || divisor.is_power_of_two() {
        return None;
    }
    let dividend = f.dfg.resolve_aliases(dividend);
    let [scaled, shift] = operands(f, quotient, Op::Ushr)?;
    let (multiplier, amount, correction) = super::body::const_div::recipe(divisor);
    if literal(shift)? != u64::from(amount) {
        return None;
    }
    let high = if correction {
        let [high, half] = operands(f, scaled, Op::Iadd)?;
        let [difference, one] = operands(f, half, Op::Ushr)?;
        if literal(one)? != 1 || operands(f, difference, Op::Isub)? != [dividend, high] {
            return None;
        }
        high
    } else {
        scaled
    };
    let [input, factor] = operands(f, high, Op::Umulhi)?;
    (input == dividend && literal(factor)? == multiplier).then_some(divisor - 1)
}

// Carry the current executable edges through the expression tree. A
// query may follow up to four parameter joins. Incoming expressions have
// their own depth limit and draw from the same instruction allowance.
type Joins<'a> = Option<(&'a Pending, &'a Flow)>;

// Two parameters of the same block receive their values together.
// Evaluate each pair on its own edge before merging the conclusions.
// Never correlate different joins or recursively assume a loop fact.
fn paired<T>(
    f: &Function, joins: Joins<'_>, x: Value, y: Value, fuel: &mut usize,
    mut combine: impl FnMut(Option<T>, Bounds, Bounds) -> Option<T>,
) -> Option<T> {
    let (pending, flow) = joins?;
    let mut result = None;
    paired_path(f, pending, flow, [x, y], fuel, &mut [None; 4], &mut |a, b| {
        result = Some(combine(result.take(), a, b)?);
        Some(())
    })?;
    result
}

// A relay may reorder columns. Re-read the two positions at every
// level and require complete edge coverage before publishing a result.
fn paired_path(
    f: &Function, pending: &Pending, flow: &Flow, pair: [Value; 2], fuel: &mut usize,
    path: &mut [Option<ir::Block>; 4], visit: &mut impl FnMut(Bounds, Bounds) -> Option<()>,
) -> Option<()> {
    let d = &f.dfg;
    let [x, y] = pair.map(|v| d.resolve_aliases(v));
    let ir::ValueDef::Param(left, _) = d.value_def(x) else { return None };
    let ir::ValueDef::Param(right, pos) = d.value_def(y) else { return None };
    if left != right || pos >= 16 || path.contains(&Some(left)) {
        return None;
    }
    let level = path.iter().position(Option::is_none)?;
    path[level] = Some(left);
    let result = pending.incoming_fact(f, flow, x, fuel, |_, a, call, fuel| {
        let b = d.resolve_aliases(call.args(&d.value_lists).nth(pos as usize)?.as_value()?);
        if matches!((d.value_def(a), d.value_def(b)),
            (ir::ValueDef::Param(..), ir::ValueDef::Param(..)))
        {
            if *fuel == 0 {
                return None;
            }
            paired_path(f, pending, flow, [a, b], fuel, path, visit)
        } else {
            visit(bounds(f, a, 4, fuel, None)?, bounds(f, b, 4, fuel, None)?)
        }
    });
    path[level] = None;
    result
}

fn paired_arithmetic(
    f: &Function, joins: Joins<'_>, args: [Value; 2], op: Op, mask: u64, fuel: &mut usize,
) -> Option<Bounds> {
    paired(f, joins, args[0], args[1], fuel, |prior: Option<Bounds>, a, b| {
        let result = a.arithmetic(b, op, mask)?;
        Some(prior.map_or(result, |previous| previous.union(result)))
    })
}

// Skip proved single-value forwarding before spending the join depth
// on a real choice. Scalar reuse can alias a root during this wave.
// Keep paired queries on the original edges to preserve correlation.
fn range_root(f: &Function, flow: &Flow, v: Value) -> Value {
    if matches!(f.dfg.value_def(v), ir::ValueDef::Param(..)) {
        f.dfg.resolve_aliases(flow.invariant(v))
    } else {
        v
    }
}

// A local bound for post-inline consumers. No pending branch facts
// cross the query, and exhaustion simply leaves the use unchanged.
pub(super) fn unsigned_high(f: &Function, v: Value) -> Option<u64> {
    bounds(f, v, 6, &mut 64, None).map(|b| b.hi)
}

fn bounds(f: &Function, v: Value, depth: u8, fuel: &mut usize, joins: Joins<'_>) -> Option<Bounds> {
    let d = &f.dfg;
    let v = d.resolve_aliases(v);
    let ty = d.value_type(v);
    if !ty.is_int() || ty.bits() > 64 {
        return None;
    }
    let mask = u64::MAX >> (64 - ty.bits());
    let unknown = Bounds::bits(0, mask);
    if depth == 0 {
        return Some(unknown);
    }
    *fuel = fuel.checked_sub(1)?;
    let v = joins.map_or(v, |(_, flow)| range_root(f, flow, v));
    let ir::ValueDef::Result(i, 0) = d.value_def(v) else {
        if let Some((pending, flow)) = joins
            && matches!(d.value_def(v), ir::ValueDef::Param(..))
            && let Some(range) = pending.joined(f, flow, v, fuel)
        {
            return Some(range);
        }
        return Some(unknown);
    };
    match d.insts[i] {
        Data::UnaryImm {
            opcode: Op::Iconst,
            imm,
        } => {
            let x = imm.bits() as u64 & mask;
            Some(Bounds::bits(x, x))
        }
        Data::Unary {
            opcode: Op::Uextend,
            arg,
        } => bounds(f, arg, depth - 1, fuel, joins),
        Data::Binary {
            opcode:
                op @ (Op::Band
                | Op::Bor
                | Op::Bxor
                | Op::Ushr
                | Op::Ishl
                | Op::Iadd
                | Op::Isub
                | Op::Imul
                | Op::UaddOverflow
                | Op::UsubOverflow
                | Op::UmulOverflow
                | Op::Urem
                | Op::Udiv),
            args: [x, y],
        } => {
            if op == Op::Isub
                && let Some(hi) = remainder_limit(f, x, y, fuel)
            {
                return Some(Bounds::interval(0, hi));
            }
            let a = bounds(f, x, depth - 1, fuel, joins)?;
            let b = bounds(f, y, depth - 1, fuel, joins)?;
            Some(match op {
                Op::Band => Bounds::bits(a.ones & b.ones, a.possible & b.possible),
                Op::Bor => Bounds::bits(a.ones | b.ones, a.possible | b.possible),
                Op::Bxor => Bounds::bits(
                    (a.ones & !b.possible) | (b.ones & !a.possible),
                    (a.possible & !b.ones) | (b.possible & !a.ones),
                ),
                Op::Ushr if b.lo == b.hi && b.hi < u64::from(ty.bits()) => {
                    Bounds::bits(a.ones >> b.lo, a.possible >> b.lo)
                }
                Op::Ishl if b.lo == b.hi && b.hi < u64::from(ty.bits()) => {
                    Bounds::bits((a.ones << b.lo) & mask, (a.possible << b.lo) & mask)
                }
                Op::Urem if b.hi > 0 => Bounds::interval(0, a.hi.min(b.hi - 1)),
                Op::Udiv => Bounds::interval(0, a.hi / b.lo.max(1)),
                _ => {
                    let range = a.arithmetic(b, op, mask)
                        .or_else(|| paired_arithmetic(f, joins, [x, y], op, mask, fuel));
                    let left = (a.ones, a.possible);
                    let right = (b.ones, b.possible);
                    let bits = match op {
                        Op::Iadd | Op::UaddOverflow => Some(sum_bits(left, right, false)),
                        Op::Isub | Op::UsubOverflow => Some(sum_bits(left, right, true)),
                        Op::Imul | Op::UmulOverflow => Some(product_bits(left, right)),
                        _ => None,
                    };
                    if let Some((ones, possible)) = bits {
                        let mut result = range.unwrap_or(unknown);
                        result.ones |= ones & mask;
                        result.possible &= possible;
                        result.lo = result.lo.max(result.ones);
                        result.hi = result.hi.min(result.possible);
                        result
                    } else {
                        range.unwrap_or(unknown)
                    }
                }
            })
        }
        _ => Some(unknown),
    }
}

// A known one in one operand and a known zero in the other disprove
// equality even when the intervals overlap. For ordering, signed order
// is monotone on each side of the sign bit separately.
fn bounded_compare(f: &Function, k: Key, fuel: &mut usize, joins: Joins<'_>) -> Option<i64> {
    let Key::Compare(cc, x, y) = k else { return None };
    let ty = f.dfg.value_type(x);
    if !ty.is_int() || ty.bits() > 64 || *fuel == 0 {
        return None;
    }
    let a = bounds(f, x, 4, fuel, joins)?;
    let b = bounds(f, y, 4, fuel, joins)?;
    compare_ranges(cc, ty, a, b).or_else(|| {
        paired(f, joins, x, y, fuel, |prior, a, b| {
            let decision = compare_ranges(cc, ty, a, b)?;
            prior.is_none_or(|old| old == decision).then_some(decision)
        })
    })
}

// Decide a comparison for one incoming edge without assuming anything
// about the other predecessors, or moving the producer across the join.
pub(super) fn edge_outcome(
    f: &Function, input: Value, cc: ir::condcodes::IntCC, literal: i64, fuel: &mut usize,
) -> Option<bool> {
    let range = bounds(f, input, 3, fuel, None)?;
    let n = literal as u64;
    compare_ranges(cc, ir::types::I64, range, Bounds::bits(n, n)).map(|v| v != 0)
}

fn compare_ranges(cc: ir::condcodes::IntCC, ty: Type, a: Bounds, b: Bounds) -> Option<i64> {
    use ir::condcodes::IntCC::*;
    if matches!(cc, Equal | NotEqual) {
        let different = a.hi < b.lo || b.hi < a.lo
            || a.ones & !b.possible != 0 || b.ones & !a.possible != 0;
        if different {
            return Some(i64::from(cc == NotEqual));
        }
        if a.lo == a.hi && b.lo == b.hi {
            return Some(i64::from(cc == Equal));
        }
        return None;
    }
    let bits = ty.bits();
    if matches!(cc, SignedLessThan | SignedLessThanOrEqual | SignedGreaterThan | SignedGreaterThanOrEqual)
        && ((a.lo ^ a.hi) | (b.lo ^ b.hi)) & (1u64 << (bits - 1)) != 0
    {
        return None;
    }
    let low = compare(cc, bits, a.lo as i64, b.hi as i64)?;
    let high = compare(cc, bits, a.hi as i64, b.lo as i64)?;
    (low == high).then_some(i64::from(low))
}

fn safe_flag(f: &Function, flag: Value, fuel: &mut usize, joins: Joins<'_>) -> bool {
    let d = &f.dfg;
    let ir::ValueDef::Result(i, 1) = d.value_def(flag) else {
        return false;
    };
    let Data::Binary {
        opcode: op @ (Op::UaddOverflow | Op::UsubOverflow | Op::UmulOverflow),
        args: [x, y],
    } = d.insts[i]
    else {
        return false;
    };
    let ty = d.value_type(x);
    if !ty.is_int() || ty.bits() > 64 || *fuel == 0 {
        return false;
    }
    *fuel -= 1;
    // Both divisions already executed. With d >= 1, q + r <= q*d + r.
    // Never delete or speculate a division, even for an unused result.
    if op == Op::UaddOverflow
        && [(x, y), (y, x)].into_iter().any(|(q, r)| {
            operands(f, q, Op::Udiv).is_some_and(|pair| Some(pair) == operands(f, r, Op::Urem))
        })
    {
        return true;
    }
    let Some(a) = bounds(f, x, 4, fuel, joins) else {
        return false;
    };
    let Some(b) = bounds(f, y, 4, fuel, joins) else {
        return false;
    };
    let mask = u64::MAX >> (64 - ty.bits());
    a.arithmetic(b, op, mask).is_some()
        || paired_arithmetic(f, joins, [x, y], op, mask, fuel).is_some()
}

#[cfg(test)]
pub(super) fn run(
    f: &mut Function, flow: &Flow, counts: &mut Counts, left: &mut usize,
    executable: bool, checked: bool,
) -> &'static str {
    run_with_loans(f, flow, counts, left, executable, checked, &[])
}

// Preflight the full region, including variadic arguments and block edges,
// before committing any decisions. Commit edge edits last, expiring Flow.
pub(super) fn run_with_loans(
    f: &mut Function,
    flow: &Flow,
    counts: &mut Counts,
    left: &mut usize,
    executable: bool,
    checked: bool,
    loans: &[(Value, super::alias::Root)],
) -> &'static str {
    macro_rules! record {
        ($($args:tt)*) => {
            if let Some(log) = &mut counts.sites {
                use std::fmt::Write as _;
                if !log.is_empty() { log.push(','); }
                write!(log, $($args)*).unwrap();
            }
        };
    }
    let n = f.dfg.num_insts();
    // A small checked helper can be just a mask, an arithmetic
    // operation, its trap and a return. A comparison can also expose
    // a predicate to callers after removing an identity from its inputs.
    if n < 6
        && !(n >= 4
            && (counts.intervals || counts.joined)
            && f.layout.blocks().take(6).any(|b| {
                f.layout.block_insts(b).any(|i| {
                    match f.dfg.insts[i].opcode() {
                        Op::UaddOverflow | Op::UsubOverflow | Op::UmulOverflow => counts.intervals,
                        Op::Icmp => counts.joined,
                        _ => false,
                    }
                })
            }))
    {
        return "tiny";
    }
    if n > 4096 || f.dfg.num_values() > 8192 || n > *left {
        return "budget";
    }
    let mut charge = n;
    // Preflight charges every operand, including block arguments. At
    // most 16384 references exist and edits only remove or redirect them.
    let mut uses = vec![0u16; f.dfg.num_values()];
    // Prefer arithmetic kernels. Calls confined to one return block
    // (for example publishing a result) do not disturb their hot loop.
    let mut calls_in = None;
    let mut compute = counts.intervals;
    let mut remainders = false;
    for b in f.layout.blocks() {
        for i in f.layout.block_insts(b) {
            remainders |= f.dfg.insts[i].opcode() == Op::Urem;
            if compute && f.dfg.insts[i].opcode().is_call() {
                compute = calls_in.is_none_or(|previous| previous == b)
                    && f.layout.last_inst(b).is_some_and(|t| f.dfg.insts[t].opcode() == Op::Return);
                calls_in = Some(b);
            }
            for (pos, v) in f.dfg.inst_values(i).enumerate() {
                charge += 1;
                if charge > 16384 || charge > *left || pos >= 256 {
                    return "budget";
                }
                uses[f.dfg.resolve_aliases(v).as_u32() as usize] += 1;
            }
        }
    }
    *left -= charge;
    let allowance = if counts.intervals {
        (*left).min(2048)
    } else {
        0
    };
    let mut fuel = allowance;
    // Query memory only for repeated addresses. Reuse the existing
    // preflight and reverse postorder. Never borrow range-query fuel.
    let mut loads = reads::Available::default();
    let read_limit = if counts.read_reuse { (*left - allowance).min(2 * n) } else { 0 };
    let mut read_fuel = read_limit;
    let mut proven_flags = Vec::new();
    let mut shifts = Vec::new();
    let mut seen = HashMap::with_capacity((n / 3).min(256));
    let mut pure = Vec::new();
    let mut branches = Vec::new();
    let mut pending = Pending::default();
    let mut known = vec![None; f.dfg.num_values()];
    let mut cursor_loop = false;
    for &block in flow.domtree.cfg_postorder().iter().rev() {
        if pending.exclude(f, flow, block) {
            counts.skipped += 1;
            continue;
        }
        // Only charge a second walk when a parameterized header can
        // branch directly to a latch jumping back to it.
        if counts.cycles && !cursor_loop && !f.dfg.block_params(block).is_empty()
            && let Some(term) = f.layout.last_inst(block)
            && let Data::Brif { blocks, .. } = f.dfg.insts[term]
            && let Some(back) = f.layout.last_inst(blocks[0].block(&f.dfg.value_lists))
            && let Data::Jump { destination, .. } = f.dfg.insts[back]
        {
            cursor_loop = destination.block(&f.dfg.value_lists) == block;
        }
        incoming(f, flow, block, &mut known, executable, &pending, counts);
        let mut cursor = f.layout.first_inst(block);
        while let Some(i) = cursor {
            cursor = f.layout.next_inst(i);
            counts.visits += 1;
            // Earlier scalar replacements can unify two addresses. Make
            // the read available immediately for comparisons, join facts,
            // guard removal and the later conversion of branches to selects.
            if read_fuel != 0 && matches!(f.dfg.insts[i], Data::Load { .. })
                && let Some(old) = loads.previous(f, flow, i, &mut read_fuel)
            {
                reuse(f, i, old, &mut uses);
                counts.reused += 1;
                counts.removed_read = true;
                record!("{i}=reuse-read({old})");
                continue;
            }
            // Keep unused address arithmetic eligible for deletion even
            // when it isn't admitted to value numbering.
            let mut address = None;
            if matches!(f.dfg.insts[i].opcode(), Op::StackAddr | Op::Ishl | Op::Ushr | Op::Sshr) {
                if counts.read_reuse {
                    address = address_key(f, i);
                }
                if address.is_none() {
                    pure.push(i);
                    continue;
                }
            }
            if (counts.stack_reads && (super::frames::plain_read(f, i)
                    || matches!(f.dfg.insts[i], Data::Load { opcode: Op::Load, flags, .. }
                        if f.dfg.mem_flags[flags].with_alias_region(None) == ir::MemFlagsData::new().with_notrap())))
                || (!loans.is_empty() && super::regions::plain_read(f, flow, loans, i))
            {
                pure.push(i);
                continue;
            }
            if discard_unused_flag(f, i, &uses) {
                record!("{i}=unused-flag");
                counts.dead += 1;
            }
            if executable {
                match f.dfg.insts[i] {
                    Data::Brif { arg, blocks, .. } => {
                        if let Some(n) = integer(f, &known, arg) {
                            let arm = usize::from(n == 0);
                            if counts.sparse && pending.taken.len() < 32 {
                                pending.taken.push((i, arm));
                            }
                            branches.push((i, blocks[arm]));
                        }
                    }
                    Data::Unary { opcode: Op::Uextend, arg } => {
                        let result = f.dfg.first_result(i);
                        let ty = f.dfg.value_type(result);
                        if ty.is_int() && ty.bits() <= 64 {
                            known[result.as_u32() as usize] = integer(f, &known, arg);
                        }
                    }
                    _ => {}
                }
            }
            if counts.joined && matches!(f.dfg.insts[i].opcode(), Op::Trapnz | Op::Trapz)
                && let Some(n) = integer(f, &known, f.dfg.inst_args(i)[0])
                && (n == 0) == (f.dfg.insts[i].opcode() == Op::Trapnz)
            {
                remove_inputs(f, i, &mut uses);
                f.layout.remove_inst(i);
                record!("{i}=constant-trap");
                counts.dead += 1;
                continue;
            }
            if fuel > 0 && f.dfg.insts[i].opcode() == Op::Trapnz {
                let flag = f.dfg.resolve_aliases(f.dfg.inst_args(i)[0]);
                // In mixed code, target checks on the immediate path
                // to a call argument. The normal legality test still
                // applies, and no argument evaluation moves.
                let feeds_call = || cursor.is_some_and(|next| {
                    let d = &f.dfg;
                    let ir::ValueDef::Result(op, 1) = d.value_def(flag) else {
                        return false;
                    };
                    d.insts[next].opcode().is_call()
                        && d.inst_args(next).iter().any(|&v| d.resolve_aliases(v) == d.first_result(op))
                });
                if !compute && !counts.unrestricted && !feeds_call() {
                    counts.deferred += 1;
                } else if safe_flag(f, flag, &mut fuel,
                    (counts.joined && executable).then_some((&pending, flow)),
                ) {
                    remove_inputs(f, i, &mut uses);
                    f.layout.remove_inst(i);
                    if let ir::ValueDef::Result(producer, 1) = f.dfg.value_def(flag) {
                        proven_flags.push(producer);
                    }
                    record!("{i}=proved-trap");
                    counts.proven += 1;
                    counts.dead += 1;
                    continue;
                }
            }
            // A normally completed trap proves its predicate for every
            // dominated use of that same SSA flag, even across calls.
            if checked && matches!(f.dfg.insts[i].opcode(), Op::Trapnz | Op::Trapz) {
                let flag = f.dfg.resolve_aliases(f.dfg.inst_args(i)[0]);
                let k = Key::Passed(f.dfg.insts[i].opcode(), flag);
                let k = if counts.joined { forwarded_key(f, flow, k) } else { k };
                if lookup_or_record(&mut seen, flow, k, block, i).is_some() {
                    remove_inputs(f, i, &mut uses);
                    f.layout.remove_inst(i);
                    record!("{i}=redundant-check");
                    counts.repeated_checks += 1;
                    counts.dead += 1;
                }
                continue;
            }
            if counts.quotient && counts.joined && executable && fuel != 0
                && let Data::Binary { opcode: op @ (Op::Udiv | Op::Urem), args } = f.dfg.insts[i]
                && let Some(x) = pending.joined_residue(f, flow, block, args, &mut fuel)
            {
                remove_inputs(f, i, &mut uses);
                if op == Op::Urem {
                    let result = f.dfg.first_result(i);
                    uses[x.as_u32() as usize] += std::mem::take(&mut uses[result.as_u32() as usize]);
                    f.dfg.clear_results(i);
                    f.dfg.change_to_alias(result, x);
                    f.layout.remove_inst(i);
                    record!("{i}=joined-residue({x})");
                    counts.reused += 1;
                    continue;
                }
                record!("{i}=joined-quotient-zero");
                f.dfg.insts[i] = Data::UnaryImm { opcode: Op::Iconst, imm: 0.into() };
                counts.folded += 1;
            }
            if counts.quotient && counts.bitfacts && shifts.len() < 8 && fuel != 0
                && let Data::Binary { opcode: Op::Udiv | Op::Urem, args: [_, divisor] } = f.dfg.insts[i]
                && let Some(bits) = divisors::single_bit(f, flow, &pending, divisor, &mut fuel)
            {
                // Defer new instructions until the operand counts and
                // value-indexed tables for this walk are no longer used.
                shifts.push((i, bits));
            }
            let Some(mut k) = address.or_else(|| key(f, i, checked, counts.joined)) else { continue };
            if counts.joined
                && let Some(source) = identity(f, k, &known, counts.bitfacts.then_some(&mut fuel))
            {
                remove_inputs(f, i, &mut uses);
                let low = f.dfg.first_result(i);
                let flag = f.dfg.inst_results(i).get(1).copied();
                let transferred = std::mem::take(&mut uses[low.as_u32() as usize]);
                uses[source.as_u32() as usize] += transferred;
                f.dfg.clear_results(i);
                record!("{i}=identity({source})");
                f.dfg.change_to_alias(low, source);
                counts.reused += 1;
                let Some(flag) = flag else {
                    f.layout.remove_inst(i);
                    continue;
                };
                let ty = f.dfg.value_type(flag);
                f.dfg.insts[i] = Data::UnaryImm { opcode: Op::Iconst, imm: 0.into() };
                f.dfg.make_inst_results_reusing(i, ty, std::iter::once(Some(flag)));
                k = Key::Constant(ty, 0);
            }
            if let Some(n) = fold(f, k, &known).or_else(|| {
                // Identical SSA operands cancel at any integer width.
                // Keep checked subtraction and its flag as two results.
                if counts.columns && let Key::Binary(Op::Bxor | Op::Isub, a, b) = k && a == b {
                    return Some(0);
                }
                // Two names for the same integer have a known ordering,
                // even when the value itself varies on every incoming edge.
                if counts.columns && let Key::Compare(cc, a, b) = k && a == b {
                    return compare(cc, f.dfg.value_type(a).bits(), 0, 0).map(i64::from);
                }
                // In call-heavy bodies restrict the query to local relations and masks.
                // Removing unrelated cold checks can disturb hot code layout.
                if !counts.bitfacts || !(compute || counts.joined) || !executable { return None; }
                let Key::Compare(cc, a, b) = k else { return None };
                // Query the original definition only for a proven single
                // incoming value. The actual SSA operands stay in place.
                let mut source = |v| {
                    if counts.joined && matches!(f.dfg.value_def(v), ir::ValueDef::Param(..)) {
                        let original = flow.resolved(f, v);
                        if !compute && original == v {
                            pending.unique(f, flow, v, &mut fuel).unwrap_or(v)
                        } else {
                            original
                        }
                    } else {
                        v
                    }
                };
                let (a, b) = (source(a), source(b));
                if remainders && counts.rem_bounds && counts.joined
                    && let Some(n) = relations::remainder(f, flow, &pending, block, cc, [a, b], &mut fuel)
                {
                    counts.comparisons += 1;
                    record!("{i}=remainder-bound");
                    return Some(n);
                }
                if !compute {
                    // Query masks and comparisons of a bit field with a
                    // constant even in a caller. A bias can reserve one or
                    // more values for sentinels. The usual width-aware
                    // bounds must prove the test, including any wrap.
                    use ir::condcodes::IntCC::{Equal, NotEqual};
                    let local = |v, other: Value| {
                        let ir::ValueDef::Result(i, 0) = f.dfg.value_def(v) else { return false };
                        match f.dfg.insts[i].opcode() {
                            Op::Band | Op::Bor => true,
                            Op::Iadd | Op::Isub | Op::Ushr | Op::Ishl | Op::Uextend => {
                                known[other.as_u32() as usize].is_some()
                            }
                            _ => false,
                        }
                    };
                    if !matches!(cc, Equal | NotEqual) || !(local(a, b) || local(b, a)) {
                        return None;
                    }
                }
                let joins = (compute && counts.joined).then_some((&pending, flow));
                let n = bounded_compare(f, Key::Compare(cc, a, b), &mut fuel, joins)?;
                counts.comparisons += 1;
                Some(n)
            }) {
                let ty = f.dfg.value_type(f.dfg.first_result(i));
                remove_inputs(f, i, &mut uses);
                f.dfg.insts[i] = Data::UnaryImm {
                    opcode: Op::Iconst,
                    imm: n.into(),
                };
                record!("{i}=constant({n})");
                counts.folded += 1;
                k = Key::Constant(ty, n);
            }
            if let Key::Constant(_, n) = k {
                known[f.dfg.first_result(i).as_u32() as usize] = Some(n);
            }
            if counts.joined {
                k = forwarded_key(f, flow, k);
            }
            if let Some(old) = lookup_or_record(&mut seen, flow, k, block, i) {
                reuse(f, i, old, &mut uses);
                record!("{i}=reuse({old})");
                counts.reused += 1;
            } else {
                // Preserve the producer until every consumer of the flag
                // has been visited, including traps and outgoing arguments.
                if counts.joined && let [low, flag] = *f.dfg.inst_results(i)
                    && let Key::Binary(op, a, b) = k
                {
                    // Checked and wrapping arithmetic agree modulo the operand
                    // width. Only publish this implication in one direction.
                    // A plain result can never justify skipping a later check.
                    if let Some(plain) = low_opcode(op) {
                        seen.insert(Key::Binary(plain, a, b), (block, i));
                    }
                    let result = if a == b && matches!(op, Op::UsubOverflow | Op::SsubOverflow) {
                        Some((0, false))
                    } else {
                        integer(f, &known, a).zip(integer(f, &known, b)).map(|(x, y)| {
                            checked_constant(op, f.dfg.value_type(low).bits(), x as u64, y as u64)
                        })
                    };
                    if let Some((word, overflow)) = result {
                        known[low.as_u32() as usize] = Some(word);
                        known[flag.as_u32() as usize] = Some(i64::from(overflow));
                    }
                }
                pure.push(i);
            }
        }
    }
    // Each operand definition dominates its use. Reverse postorder thus
    // lets one backwards sweep retire dead chains. Branch arguments, unproved memory,
    // calls and every instruction outside the whitelist are observable roots.
    #[cfg(test)]
    {
        let mut expected = vec![0u16; f.dfg.num_values()];
        for block in f.layout.blocks() {
            for i in f.layout.block_insts(block) {
                for v in f.dfg.inst_values(i) {
                    expected[f.dfg.resolve_aliases(v).as_u32() as usize] += 1;
                }
            }
        }
        assert_eq!(uses, expected);
    }
    counts.queries = allowance - fuel;
    counts.visits += read_limit - read_fuel;
    *left -= counts.queries + (read_limit - read_fuel);
    // Changing the producer earlier would invalidate expression keys.
    for i in proven_flags {
        if discard_unused_flag(f, i, &uses) {
            record!("{i}=unused-flag");
            counts.dead += 1;
        }
    }
    // Reuse preflight's operand charge for a bounded demand walk.
    let cost = charge + uses.len();
    // Dropping a private result field can remove the last use of a recurrence.
    if counts.cycles && (counts.folded != 0 || counts.projected_result) && branches.is_empty()
        && cost <= 1024 && cost <= *left
    {
        *left -= cost;
        counts.visits += cost;
        counts.pruned += super::induction::dead_cycles(f, flow, &pure, &mut uses);
    }
    let mut retire = |f: &mut Function, i: Inst, uses: &mut [u16]| {
        if f.dfg.inst_results(i).iter().all(|v| uses[v.as_u32() as usize] == 0) {
            remove_inputs(f, i, uses);
            f.layout.remove_inst(i);
            if counts.stack_reads && super::frames::plain_read(f, i) {
                record!("{i}=dead-slot-read");
            } else if matches!(f.dfg.insts[i], Data::Load { flags, .. } if f.dfg.mem_flags[flags].notrap()) {
                record!("{i}=dead-proved-read");
            } else if f.dfg.insts[i].opcode() == Op::Load {
                counts.removed_read = true;
                record!("{i}=dead-field-read");
            } else {
                record!("{i}=dead");
            }
            return 1;
        }
        if counts.joined && let [low, flag] = *f.dfg.inst_results(i)
            && uses[flag.as_u32() as usize] == 0
            && let Some(word) = known[low.as_u32() as usize]
        {
            remove_inputs(f, i, uses);
            let ty = f.dfg.value_type(low);
            f.dfg.insts[i] = Data::UnaryImm { opcode: Op::Iconst, imm: word.into() };
            f.dfg.make_inst_results_reusing(i, ty, std::iter::once(Some(low)));
            record!("{i}=constant({word})");
            counts.folded += 1;
        }
        0
    };
    // On a revisit, retire consumers before their incoming columns and
    // producers. Pending branch replacements retain their own argument
    // lists, so defer column edits until the CFG is stable.
    if counts.prune && branches.is_empty() {
        for &block in flow.domtree.cfg_postorder() {
            while pure.last().is_some_and(|&i| f.layout.inst_block(i) == Some(block)) {
                counts.dead += retire(f, pure.pop().unwrap(), &mut uses);
            }
            counts.pruned += super::induction::prune(f, flow, block, &mut uses);
        }
        debug_assert!(pure.is_empty());
    } else {
        for i in pure.into_iter().rev() {
            counts.dead += retire(f, i, &mut uses);
        }
    }
    if cursor_loop && branches.is_empty() && cost <= 1024 && cost <= *left {
        *left -= cost;
        counts.visits += cost;
        super::induction::finite(f, flow, &uses, &mut branches);
    }
    for (i, bits) in shifts {
        divisors::reduce(f, i, bits);
        counts.folded += 1;
        record!("{i}=single-bit-divisor");
        if bits == divisors::Bits::ExactlyOne {
            record!("{i}=nonzero-divisor");
        }
    }
    counts.branches = branches.len();
    for (i, destination) in branches {
        record!("{i}=jump({})", destination.block(&f.dfg.value_lists));
        f.dfg.insts[i] = Data::Jump { opcode: Op::Jump, destination };
    }
    if counts.pruned + counts.dead + counts.reused + counts.folded + counts.branches > 0 {
        "applied"
    } else {
        "no-match"
    }
}

// A widened or masked dividend may acquire a much tighter bound
// after inlining. Recognize the exact constant remainder recipe, then
// simplify both the quotient (possibly shared by /) and its product.
// The original dividend is still evaluated, including any traps.
fn narrow_remainder(
    f: &mut Function, x: Value, product: Value, fuel: &mut usize,
) -> Option<&'static str> {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, ValueDef, condcodes::IntCC, types::I64};
    let d = &f.dfg;
    let [q, scale] = operands(f, product, Op::Imul)?;
    let ValueDef::Result(mul, 0) = d.value_def(d.resolve_aliases(product)) else { return None };
    let ValueDef::Result(shift, 0) = d.value_def(q) else { return None };
    if d.insts[shift].opcode() != Op::Ushr { return None }
    let divisor = remainder_limit(f, x, product, fuel)?.checked_add(1)?;
    let x = d.resolve_aliases(x);
    let high = bounds(f, x, 6, fuel, None)?.hi;
    if high < divisor {
        let zero = Data::UnaryImm { opcode: Op::Iconst, imm: 0.into() };
        f.dfg.insts[shift] = zero;
        f.dfg.insts[mul] = zero;
        return Some("small-dividend");
    }
    // Avoid computing twice the divisor, which can itself overflow.
    if high - divisor >= divisor { return None }
    // The literal used by the multiply need not dominate the shift.
    let mut before = FuncCursor::new(f).at_inst(shift);
    let limit = before.ins().iconst(I64, divisor as i64);
    let reduce = before.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, x, limit);
    let zero = FuncCursor::new(f).at_inst(mul).ins().iconst(I64, 0);
    f.dfg.insts[shift] = Data::Unary { opcode: Op::Uextend, arg: reduce };
    f.dfg.insts[mul] = Data::Ternary { opcode: Op::Select, args: [reduce, scale, zero] };
    Some("single-subtraction")
}

// Unsigned quotient and remainder have the same zero-divisor trap. Keep
// that trap at the first operation, with its original operands and site.
// Once it completes, q*y <= x and x - q*y is the exact remainder.
pub(super) fn remainders(f: &mut Function, budget: &mut usize, mut sites: Option<&mut String>) -> (usize, usize) {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::InstBuilder;
    let size = f.dfg.num_insts();
    if !(3..=2048).contains(&size) || size > *budget {
        return (0, 0);
    }
    let extra = (*budget - size).min(192);
    let mut fuel = extra;
    let mut changed = 0;
    // A paired remainder becomes a subtraction. Retain its exact
    // bound for later users even when the opcode no longer records it.
    let mut residues = [None; 8];
    let mut block = f.layout.entry_block();
    'blocks: while let Some(b) = block {
        block = f.layout.next_block(b);
        // Never take a sibling quotient from a different block.
        let mut recent = [None; 4];
        let mut cursor = f.layout.first_inst(b);
        while let Some(i) = cursor {
            cursor = f.layout.next_inst(i);
            let Data::Binary {
                opcode: op @ (Op::Udiv | Op::Urem | Op::Isub),
                args,
            } = f.dfg.insts[i]
            else {
                continue;
            };
            let [x, y] = args.map(|v| f.dfg.resolve_aliases(v));
            let mut record = |reason: &str| {
                if let Some(log) = sites.as_deref_mut() {
                    use std::fmt::Write as _;
                    if !log.is_empty() { log.push(','); }
                    write!(log, "{b}/{i}:{op}={reason}").unwrap();
                }
            };
            if op == Op::Isub {
                if fuel >= 12 && let Some(reason) = narrow_remainder(f, x, y, &mut fuel) {
                    record(reason);
                    changed += 1;
                    if changed == residues.len() { break 'blocks }
                }
                continue;
            }
            if f.dfg.value_type(x) != ir::types::I64 {
                record("width");
                continue;
            }
            // The SSA dividend must come from a completed remainder
            // by this very divisor. Its first execution proves both
            // nonzero and x < y, including after helper inlining.
            let bounded = matches!(f.dfg.value_def(x), ir::ValueDef::Result(source, 0)
                if matches!(f.dfg.insts[source],
                    Data::Binary { opcode: Op::Urem, args: [_, divisor] }
                        if f.dfg.resolve_aliases(divisor) == y))
                || residues[..changed].contains(&Some((x, y)));
            if bounded {
                record(if op == Op::Udiv { "zero" } else { "identity" });
                if op == Op::Udiv {
                    f.dfg.insts[i] = Data::UnaryImm { opcode: Op::Iconst, imm: 0.into() };
                } else {
                    let result = f.dfg.first_result(i);
                    f.dfg.clear_results(i);
                    f.dfg.change_to_alias(result, x);
                    f.layout.remove_inst(i);
                }
                changed += 1;
                if changed == residues.len() { break 'blocks; }
                continue;
            }
            let pair = recent.iter_mut().find(|entry| {
                matches!(entry, Some((a, d, prev, _)) if (*a, *d) == (x, y) && *prev != op)
            }).and_then(Option::take);
            let Some((_, _, prev, first)) = pair else {
                record("remember");
                recent.rotate_right(1);
                recent[0] = Some((x, y, op, i));
                continue;
            };
            if let Some(log) = sites.as_deref_mut() {
                use std::fmt::Write as _;
                write!(log, ",{b}/{i}:{op}=pair({first})").unwrap();
            }
            let (rem, q) = if prev == Op::Udiv {
                (i, f.dfg.first_result(first))
            } else {
                let site = f.srcloc(first);
                let q = FuncCursor::new(f).with_srcloc(site).at_inst(first).ins().udiv(x, y);
                let result = f.dfg.first_result(i);
                f.dfg.clear_results(i);
                f.dfg.change_to_alias(result, q);
                f.layout.remove_inst(i);
                (first, q)
            };
            let product = FuncCursor::new(f).at_inst(rem).ins().imul(q, y);
            f.dfg.insts[rem] = Data::Binary { opcode: Op::Isub, args: [x, product] };
            residues[changed] = Some((f.dfg.first_result(rem), y));
            changed += 1;
            if changed == residues.len() {
                break 'blocks;
            }
        }
    }
    let visits = size + (extra - fuel);
    *budget -= visits;
    (visits, changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{
        InstBuilder,
        condcodes::IntCC,
        types::{I8, I64},
    };

    #[test]
    fn call_argument_equivalence_is_bounded_and_preserves_operand_order() {
        let mut f = Function::new();
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        let x = f.dfg.append_block_param(b, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(b);
        let a = pos.ins().iconst(I64, 9);
        let b = pos.ins().iconst(I64, 9);
        let byte = pos.ins().iconst(I8, 9);
        let (sum, flag) = pos.ins().uadd_overflow(x, a);
        let (swapped, other_flag) = pos.ins().uadd_overflow(b, x);
        let left = pos.ins().isub(x, a);
        let right = pos.ins().isub(b, x);
        let same_argument = |f: &Function, a, b, fuel: &mut usize|
            same_value(f, a, b, fuel, &|v| v);
        assert!(same_argument(&f, sum, swapped, &mut 8));
        assert!(!same_argument(&f, sum, swapped, &mut 1));
        assert!(!same_argument(&f, flag, other_flag, &mut 8));
        assert!(!same_argument(&f, left, right, &mut 8));
        assert!(!same_argument(&f, a, byte, &mut 8));
        assert!(same_argument(&f, x, x, &mut 0));
    }

    #[test]
    fn known_arithmetic_bits_cover_every_four_bit_input_and_wrap() {
        for x in 0..16u64 {
            for y in 0..16u64 {
                for mx in 0..16 {
                    for my in 0..16 {
                        let a = (x & mx, x | (!mx & 15));
                        let b = (y & my, y | (!my & 15));
                        let (ones, possible) = product_bits(a, b);
                        assert_eq!((x * y) & ones, ones);
                        assert_eq!((x * y) & possible, x * y);
                        for (sub, actual) in [(false, x + y), (true, x.wrapping_sub(y))] {
                            let (ones, possible) = sum_bits(a, b, sub);
                            assert_eq!(actual & ones, ones);
                            assert_eq!(actual & possible, actual);
                        }
                    }
                }
            }
        }
        assert_eq!(product_bits((0, u64::MAX << 32), (0, u64::MAX << 32)), (0, 0));
        assert_eq!(product_bits((3, u64::MAX), (3, u64::MAX)), (1, u64::MAX - 2));
        assert_eq!(sum_bits((0, u64::MAX - 7), (5, 5), false), (5, u64::MAX - 2));
    }

    #[test]
    fn checked_constant_widths_match_machine_arithmetic() {
        macro_rules! verify {
            ($unsigned:ty, $signed:ty) => {{
                let max = <$unsigned>::MAX;
                let sign = max / 2 + 1;
                let values = [0, 1, 2, sign - 1, sign, sign + 1, max - 1, max];
                for x in values {
                    for y in values {
                        let (a, b) = (x as $signed, y as $signed);
                        for (op, (word, flag)) in [
                            (Op::UaddOverflow, x.overflowing_add(y)),
                            (Op::UsubOverflow, x.overflowing_sub(y)),
                            (Op::UmulOverflow, x.overflowing_mul(y)),
                        ] {
                            assert_eq!(checked_constant(op, <$unsigned>::BITS, x as u64, y as u64),
                                (word as i64, flag));
                        }
                        for (op, (word, flag)) in [
                            (Op::SaddOverflow, a.overflowing_add(b)),
                            (Op::SsubOverflow, a.overflowing_sub(b)),
                            (Op::SmulOverflow, a.overflowing_mul(b)),
                        ] {
                            assert_eq!(checked_constant(op, <$signed>::BITS, a as u64, b as u64),
                                (word as $unsigned as i64, flag));
                        }
                    }
                }
            }};
        }
        verify!(u8, i8);
        verify!(u16, i16);
        verify!(u32, i32);
        verify!(u64, i64);
    }

    #[test]
    fn checked_constants_keep_failure_and_live_flag_uses() {
        for (x, overflow, keep) in [(5, false, false), (5, false, true), (127, true, false)] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let mut pos = FuncCursor::new(&mut f).at_bottom(b);
            let input = pos.ins().iconst(I8, x);
            let scale = pos.ins().iconst(I8, 2);
            let (low, flag) = pos.ins().smul_overflow(input, scale);
            let trap = pos.ins().trapnz(flag, ir::TrapCode::unwrap_user(1));
            let wide = pos.ins().uextend(I64, low);
            if keep {
                pos.ins().return_(&[low, wide, flag]);
            } else {
                pos.ins().return_(&[low, wide]);
            }
            let flow = Flow::new(&f);
            let mut counts = Counts { joined: true, ..Counts::default() };
            run(&mut f, &flow, &mut counts, &mut 512, true, true);
            assert_eq!(f.layout.inst_block(trap).is_some(), overflow);
            let ir::ValueDef::Result(i, _) = f.dfg.value_def(low) else { unreachable!() };
            assert_eq!(f.dfg.insts[i].opcode(), if keep || overflow { Op::SmulOverflow } else { Op::Iconst });
            let ir::ValueDef::Result(j, _) = f.dfg.value_def(wide) else { unreachable!() };
            assert!(matches!(key(&f, j, true, true), Some(Key::Constant(I64, n)) if n == x * 2));
        }
    }

    #[test]
    fn checked_identities_preserve_live_flags_and_subtraction_order() {
        let mut f = Function::new();
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        let x = f.dfg.append_block_param(b, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(b);
        let zero = pos.ins().iconst(I64, 0);
        let one = pos.ins().iconst(I64, 1);
        let (sum, a) = pos.ins().sadd_overflow(zero, x);
        let (diff, b) = pos.ins().usub_overflow(sum, zero);
        let (product, c) = pos.ins().smul_overflow(one, diff);
        let (reverse, d) = pos.ins().usub_overflow(zero, product);
        let keep = pos.ins().trapnz(d, ir::TrapCode::unwrap_user(1));
        let remove = pos.ins().trapnz(c, ir::TrapCode::unwrap_user(2));
        let fail = pos.ins().trapz(c, ir::TrapCode::unwrap_user(3));
        pos.ins().return_(&[sum, diff, product, reverse, a, b, c, d]);
        let flow = Flow::new(&f);
        let mut counts = Counts { joined: true, ..Counts::default() };
        run(&mut f, &flow, &mut counts, &mut 512, true, true);
        for result in [sum, diff, product] {
            assert_eq!(f.dfg.resolve_aliases(result), x);
        }
        for flag in [a, b, c] {
            let ir::ValueDef::Result(i, _) = f.dfg.value_def(f.dfg.resolve_aliases(flag)) else { unreachable!() };
            assert!(matches!(key(&f, i, true, true), Some(Key::Constant(I8, 0))));
        }
        assert_ne!(f.dfg.resolve_aliases(reverse), x);
        assert!(f.layout.inst_block(keep).is_some());
        assert!(f.layout.inst_block(remove).is_none());
        assert!(f.layout.inst_block(fail).is_some());
    }

    #[test]
    fn comparison_reuse_preserves_order_and_conversion_kind() {
        for enabled in [false, true] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let x = f.dfg.append_block_param(b, I64);
            let y = f.dfg.append_block_param(b, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(b);
            let a = pos.ins().icmp(IntCC::UnsignedLessThan, x, y);
            let same = pos.ins().icmp(IntCC::UnsignedGreaterThan, y, x);
            let different = pos.ins().icmp(IntCC::SignedGreaterThan, y, x);
            let first = pos.ins().uextend(I64, a);
            let repeat = pos.ins().uextend(I64, same);
            let signed = pos.ins().sextend(I64, a);
            let narrow = pos.ins().uextend(ir::types::I32, a);
            pos.ins().return_(&[first, repeat, signed, narrow, different]);
            let flow = Flow::new(&f);
            let mut counts = Counts { joined: enabled, ..Counts::default() };
            run(&mut f, &flow, &mut counts, &mut 512, true, true);
            assert_eq!(f.dfg.resolve_aliases(repeat) == first, enabled);
            assert_eq!(f.dfg.resolve_aliases(same) == a, enabled);
            for v in [signed, narrow, different] {
                assert_eq!(f.dfg.resolve_aliases(v), v);
            }
        }
    }

    #[test]
    fn conversions_truncate_before_extending_the_sign() {
        let mut f = Function::new();
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        let mut pos = FuncCursor::new(&mut f).at_bottom(b);
        let wide = pos.ins().iconst(I64, 384);
        let byte = pos.ins().ireduce(I8, wide);
        let signed = pos.ins().sextend(I64, byte);
        let unsigned = pos.ins().uextend(I64, byte);
        let half = pos.ins().sextend(ir::types::I16, byte);
        pos.ins().return_(&[byte, signed, unsigned, half]);
        let flow = Flow::new(&f);
        let mut counts = Counts { joined: true, ..Counts::default() };
        run(&mut f, &flow, &mut counts, &mut 512, true, true);
        for (v, expected) in [(byte, 128), (signed, -128), (unsigned, 128), (half, 65408)] {
            let ir::ValueDef::Result(i, _) = f.dfg.value_def(v) else { unreachable!() };
            assert!(key(&f, i, true, true) == Some(Key::Constant(f.dfg.value_type(v), expected)));
        }
    }

    #[test]
    fn bounded_comparisons_respect_wide_sign_boundaries() {
        use IntCC::*;
        for ty in [ir::types::I16, ir::types::I32, I64] {
            let mut f = Function::new();
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            let x = f.dfg.append_block_param(block, ty);
            let mut pos = FuncCursor::new(&mut f).at_bottom(block);
            let sign = pos.ins().iconst(ty, (1u64 << (ty.bits() - 1)) as i64);
            let low = pos.ins().iconst(ty, ((1u64 << (ty.bits() - 1)) - 1) as i64);
            let zero = pos.ins().iconst(ty, 0);
            let negative = pos.ins().bor(x, sign);
            let positive = pos.ins().band(x, low);
            let decide = |cc, a, b| bounded_compare(&f, Key::Compare(cc, a, b), &mut 64, None);
            assert_eq!(decide(SignedLessThan, negative, positive), Some(1));
            assert_eq!(decide(UnsignedLessThan, negative, positive), Some(0));
            assert_eq!(decide(SignedGreaterThan, positive, negative), Some(1));
            assert_eq!(decide(UnsignedGreaterThan, positive, negative), Some(0));
            assert_eq!(decide(Equal, negative, positive), Some(0));
            assert_eq!(decide(SignedLessThan, x, zero), None);
            assert_eq!(decide(SignedLessThanOrEqual, negative, sign), None);
            assert_eq!(decide(UnsignedGreaterThanOrEqual, positive, low), None);
        }
    }

    #[test]
    fn bounded_comparisons_agree_with_every_byte_and_preserve_unknowns() {
        use IntCC::*;
        for (mask, tag, limit) in [
            (245u8, 8u8, 10u8),
            (245, 8, 12),
            (31, 0, 32),
            (31, 128, 32),
            (0, 255, 255),
            (255, 0, 127),
            (128, 0, 128),
        ] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let x = f.dfg.append_block_param(b, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(b);
            let m = pos.ins().iconst(I8, i64::from(mask));
            let t = pos.ins().iconst(I8, i64::from(tag));
            let y = pos.ins().iconst(I8, i64::from(limit));
            let masked = pos.ins().band(x, m);
            let tagged = pos.ins().bor(masked, t);
            for cc in [
                Equal, NotEqual, SignedLessThan, SignedLessThanOrEqual,
                SignedGreaterThan, SignedGreaterThanOrEqual, UnsignedLessThan,
                UnsignedLessThanOrEqual, UnsignedGreaterThan, UnsignedGreaterThanOrEqual,
            ] {
                let key = Key::Compare(cc, tagged, y);
                assert_eq!(bounded_compare(&f, key, &mut 0, None), None);
                let decision = bounded_compare(&f, key, &mut 64, None);
                if cc == Equal && mask == 245 {
                    assert_eq!(decision, (limit == 10).then_some(0));
                }
                if let Some(answer) = decision {
                    for byte in 0..=u8::MAX {
                        let v = (byte & mask) | tag;
                        let (a, b) = (v as i8, limit as i8);
                        let truth = match cc {
                            Equal => v == limit,
                            NotEqual => v != limit,
                            SignedLessThan => a < b,
                            SignedLessThanOrEqual => a <= b,
                            SignedGreaterThan => a > b,
                            SignedGreaterThanOrEqual => a >= b,
                            UnsignedLessThan => v < limit,
                            UnsignedLessThanOrEqual => v <= limit,
                            UnsignedGreaterThan => v > limit,
                            UnsignedGreaterThanOrEqual => v >= limit,
                        };
                        assert_eq!(answer, i64::from(truth), "{cc:?} {byte} {mask} {tag} {limit}");
                    }
                }
            }
        }
    }

    #[test]
    fn paired_residue_keeps_its_bound_across_blocks_only_for_the_original_divisor() {
        let mut f = Function::new();
        let entry = f.dfg.make_block();
        let exit = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(exit);
        let [x, y, other] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let r = pos.ins().urem(x, y);
        pos.ins().udiv(x, y);
        pos.ins().jump(exit, &[]);
        pos.goto_bottom(exit);
        let zero = pos.ins().udiv(r, y);
        let same = pos.ins().urem(r, y);
        let unknown = pos.ins().udiv(r, other);
        pos.ins().return_(&[]);
        let size = f.dfg.num_insts();
        let mut sites = String::new();
        assert_eq!(remainders(&mut f, &mut 128, Some(&mut sites)), (size, 3));
        assert!(sites.contains(":udiv=zero") && sites.contains(":urem=identity"));
        assert!(sites.ends_with(":udiv=remember"));
        assert_eq!(f.dfg.resolve_aliases(same), r);
        let opcode = |v| {
            let ir::ValueDef::Result(i, _) = f.dfg.value_def(v) else { unreachable!() };
            f.dfg.insts[i].opcode()
        };
        assert_eq!(opcode(r), Op::Isub);
        assert_eq!(opcode(zero), Op::Iconst);
        assert_eq!(opcode(unknown), Op::Udiv);
        assert_eq!(f.dfg.insts[f.layout.first_inst(entry).unwrap()].opcode(), Op::Udiv);
    }

    #[test]
    fn quotient_reuse_preserves_order_width_and_budget() {
        for ty in [I8, I64] {
            for reverse in [false, true] {
                let mut f = Function::new();
                let entry = f.dfg.make_block();
                let exit = f.dfg.make_block();
                f.layout.append_block(entry);
                f.layout.append_block(exit);
                let x = f.dfg.append_block_param(entry, ty);
                let y = f.dfg.append_block_param(entry, ty);
                let mut p = FuncCursor::new(&mut f).at_bottom(entry);
                p.ins().sdiv(x, y);
                p.ins().srem(x, y);
                p.ins().udiv(x, y);
                p.ins().jump(exit, &[]);
                p.goto_bottom(exit);
                p.ins().urem(x, y);
                p.ins().udiv(y, x);
                for _ in 0..9 {
                    let (q, r) = if reverse {
                        let r = p.ins().urem(x, y);
                        (p.ins().udiv(x, y), r)
                    } else {
                        (p.ins().udiv(x, y), p.ins().urem(x, y))
                    };
                    p.ins().bxor(q, r);
                }
                p.ins().return_(&[]);
                let size = f.dfg.num_insts();
                let original = f.display().to_string();
                let mut fuel = size - 1;
                assert_eq!(remainders(&mut f, &mut fuel, None), (0, 0));
                assert_eq!(original, f.display().to_string());
                fuel = size;
                let expected = if ty == I64 { 8 } else { 0 };
                assert_eq!(remainders(&mut f, &mut fuel, None), (size, expected));
                assert_eq!(fuel, 0);
                let code = f.display().to_string();
                assert_eq!(code.matches("urem").count(), 10 - expected);
                assert_eq!(code.matches("udiv").count(), 11);
                assert_eq!(code.matches("srem").count(), 1);
                assert_eq!(code.matches("sdiv").count(), 1);
            }
        }
    }

    #[test]
    fn reciprocal_bound_requires_exact_operands() {
        for divisor in [3u64, 7, 1023, u64::MAX] {
            for wrong in ["none", "factor", "shift", "input", "product"] {
                let mut f = Function::new();
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                let x = f.dfg.append_block_param(b, I64);
                let y = f.dfg.append_block_param(b, I64);
                let (factor, shift, correction) = super::super::body::const_div::recipe(divisor);
                let mut p = FuncCursor::new(&mut f).at_bottom(b);
                let c = p
                    .ins()
                    .iconst(I64, (factor ^ u64::from(wrong == "factor")) as i64);
                let input = if wrong == "input" { y } else { x };
                let mut high = p.ins().umulhi(input, c);
                if correction {
                    let diff = p.ins().isub(x, high);
                    let one = p.ins().iconst(I64, 1);
                    let half = p.ins().ushr(diff, one);
                    high = p.ins().iadd(high, half);
                }
                let count = p
                    .ins()
                    .iconst(I64, i64::from(shift) + i64::from(wrong == "shift"));
                let quotient = p.ins().ushr(high, count);
                let scale = p.ins().iconst(
                    I64,
                    if wrong == "product" {
                        0
                    } else {
                        divisor as i64
                    },
                );
                let product = p.ins().imul(quotient, scale);
                assert_eq!(remainder_limit(&f, x, product, &mut 11), None);
                assert_eq!(
                    remainder_limit(&f, x, product, &mut 12),
                    (wrong == "none").then_some(divisor - 1)
                );
            }
        }
    }

    #[test]
    fn shared_reciprocal_uses_the_dividend_bound_only_when_it_fits() {
        use ir::AbiParam;
        for (divisor, maximum, expected) in [
            (7, 6, Some("small-dividend")),
            (7, 7, Some("single-subtraction")),
            (7, 13, Some("single-subtraction")),
            (7, 14, None),
            (245, 255, Some("single-subtraction")),
            (37, u64::MAX, None),
            (u64::MAX, u64::MAX, Some("single-subtraction")),
        ] {
            let mut f = Function::new();
            f.signature.params.push(AbiParam::new(I64));
            f.signature.returns.resize(2, AbiParam::new(I64));
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let input = f.dfg.append_block_param(b, I64);
            let (factor, shift, correct) = super::super::body::const_div::recipe(divisor);
            let mut p = FuncCursor::new(&mut f).at_bottom(b);
            let mask = p.ins().iconst(I64, maximum as i64);
            let x = p.ins().band(input, mask);
            let c = p.ins().iconst(I64, factor as i64);
            let mut high = p.ins().umulhi(x, c);
            if correct {
                let diff = p.ins().isub(x, high);
                let one = p.ins().iconst(I64, 1);
                let half = p.ins().ushr(diff, one);
                high = p.ins().iadd(high, half);
            }
            let amount = p.ins().iconst(I64, i64::from(shift));
            let q = p.ins().ushr(high, amount);
            let scale = p.ins().iconst(I64, divisor as i64);
            let product = p.ins().imul(q, scale);
            let rem = p.ins().isub(x, product);
            p.ins().return_(&[q, rem]);
            let original = f.display().to_string();
            let size = f.dfg.num_insts();
            assert_eq!(remainders(&mut f, &mut (size + 11), None), (size, 0));
            assert_eq!(original, f.display().to_string());
            let mut log = String::new();
            let mut budget = 400;
            let (cost, count) = remainders(&mut f, &mut budget, Some(&mut log));
            assert_eq!(budget + cost, 400);
            assert_eq!(count, usize::from(expected.is_some()));
            match expected {
                None => assert_eq!(original, f.display().to_string()),
                Some(reason) => assert!(log.ends_with(reason), "{log}"),
            }
            let flags = cranelift_codegen::settings::Flags::new(cranelift_codegen::settings::builder());
            cranelift_codegen::verify_function(&f, &flags).unwrap();
        }
    }

    #[test]
    fn residue_requires_the_matching_divisor_on_each_arm() {
        for valid in [false, true] {
            let mut f = Function::new();
            let [entry, join] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(entry);
            f.layout.append_block(join);
            let gate = f.dfg.append_block_param(entry, I8);
            let [v, d, e] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
            let [x, y] = [(); 2].map(|_| f.dfg.append_block_param(join, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let a = pos.ins().urem(v, d);
            let b = pos.ins().urem(v, e);
            let other = if valid { e } else { d };
            let branch = pos.ins().brif(gate, join, &[a.into(), d.into()], join, &[b.into(), other.into()]);
            pos.goto_bottom(join);
            let q = pos.ins().udiv(x, y);
            pos.ins().return_(&[q]);
            let flow = Flow::new(&f);
            let mut pending = Pending::default();
            let check = |pending: &Pending, fuel: &mut usize| {
                pending.joined_residue(&f, &flow, join, [x, y], fuel)
            };
            assert_eq!(check(&pending, &mut 0), None);
            assert_eq!(check(&pending, &mut 16), valid.then_some(x));
            assert_eq!(relations::remainder(&f, &flow, &pending, join,
                IntCC::UnsignedGreaterThan, [y, x], &mut 16), valid.then_some(1));
            pending.taken.push((branch, 0));
            assert_eq!(check(&pending, &mut 16), Some(x));
            pending.taken[0].1 = 1;
            assert_eq!(check(&pending, &mut 16), valid.then_some(x));
        }
    }

    #[test]
    fn paired_inputs_require_agreement_on_every_arm() {
        for (second, safe) in [(200, true), (180, false)] {
            let mut f = Function::new();
            let [entry, join] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(entry);
            f.layout.append_block(join);
            let gate = f.dfg.append_block_param(entry, I8);
            let a = f.dfg.append_block_param(join, I8);
            let b = f.dfg.append_block_param(join, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let x = pos.ins().iconst(I8, 20);
            let y = pos.ins().iconst(I8, 10);
            let u = pos.ins().iconst(I8, second);
            let v = pos.ins().iconst(I8, 190);
            pos.ins().brif(gate, join, &[x.into(), y.into()], join, &[u.into(), v.into()]);
            pos.goto_bottom(join);
            let (delta, flag) = pos.ins().usub_overflow(a, b);
            pos.ins().trapnz(flag, ir::TrapCode::unwrap_user(1));
            pos.ins().return_(&[delta]);
            let flow = Flow::new(&f);
            let pending = Pending::default();
            let joins = Some((&pending, &flow));
            let key = Key::Compare(IntCC::UnsignedGreaterThan, a, b);
            assert_eq!(bounded_compare(&f, key, &mut 128, joins), safe.then_some(1));
            assert_eq!(bounded_compare(&f, key, &mut 128, None), None);
            assert_eq!(safe_flag(&f, flag, &mut 128, joins), safe);
            assert!(!safe_flag(&f, flag, &mut 128, None));
            assert!(paired_arithmetic(&f, joins, [a, b], Op::Isub, 255, &mut 3).is_none());
            if safe {
                let range = bounds(&f, delta, 4, &mut 128, joins).unwrap();
                assert_eq!((range.lo, range.hi), (10, 10));
            }
        }
    }

    #[test]
    fn paired_relays_follow_reordered_columns_and_require_complete_coverage() {
        for (cycle, delta, safe) in [(false, 190, true), (false, 210, false), (true, 190, false)] {
            let mut f = Function::new();
            let [entry, join, relay, exit] = [(); 4].map(|_| f.dfg.make_block());
            for block in [entry, join, relay, exit] {
                f.layout.append_block(block);
            }
            let gate = f.dfg.append_block_param(entry, I8);
            let high = f.dfg.append_block_param(join, I8);
            let low = f.dfg.append_block_param(join, I8);
            let b = f.dfg.append_block_param(relay, I8);
            let a = f.dfg.append_block_param(relay, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let x = pos.ins().iconst(I8, 20);
            let y = pos.ins().iconst(I8, 10);
            let u = pos.ins().iconst(I8, 200);
            let v = pos.ins().iconst(I8, delta);
            pos.ins().brif(gate, join, &[x.into(), y.into()], join, &[u.into(), v.into()]);
            pos.goto_bottom(join);
            pos.ins().jump(relay, &[low.into(), high.into()]);
            pos.goto_bottom(relay);
            if cycle {
                pos.ins().brif(gate, join, &[a.into(), b.into()], exit, &[]);
            } else {
                pos.ins().jump(exit, &[]);
            }
            pos.goto_bottom(exit);
            pos.ins().return_(&[a, b]);
            let flow = Flow::new(&f);
            let pending = Pending::default();
            let joins = Some((&pending, &flow));
            let query = |fuel: &mut usize| paired_arithmetic(&f, joins, [a, b], Op::Isub, 255, fuel);
            assert_eq!(query(&mut 128).map(|r| (r.lo, r.hi)), safe.then_some((10, 10)));
            assert!(query(&mut 5).is_none());
            let key = Key::Compare(IntCC::UnsignedGreaterThan, a, b);
            assert_eq!(bounded_compare(&f, key, &mut 128, joins), safe.then_some(1));
        }
    }

    #[test]
    fn joined_arithmetic_keeps_the_first_possible_overflow() {
        // A doubled byte has a clear low bit without join facts, so adding one
        // always fits. The odd multiplier still requires the joined range.
        for (joined, factor, upper, offset) in [
            (false, 2, 127, 1), (true, 2, 127, 1),
            (false, 3, 84, 3), (true, 3, 84, 3),
        ] {
            let mut f = Function::new();
            let [entry, join] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(entry);
            f.layout.append_block(join);
            let x = f.dfg.append_block_param(entry, I8);
            let gate = f.dfg.append_block_param(entry, I8);
            let field = f.dfg.append_block_param(join, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let narrow = pos.ins().iconst(I8, 63);
            let wide = pos.ins().iconst(I8, upper);
            let a = pos.ins().band(x, narrow);
            let b = pos.ins().band(x, wide);
            pos.ins().brif(gate, join, &[a.into()], join, &[b.into()]);
            pos.goto_bottom(join);
            let scale = pos.ins().iconst(I8, factor);
            let (product, carry) = pos.ins().umul_overflow(field, scale);
            let multiply = pos.ins().trapnz(carry, ir::TrapCode::unwrap_user(1));
            let one = pos.ins().iconst(I8, 1);
            let delta = pos.ins().iconst(I8, offset);
            let (sum, carry) = pos.ins().uadd_overflow(product, delta);
            let add = pos.ins().trapnz(carry, ir::TrapCode::unwrap_user(2));
            let (next, carry) = pos.ins().uadd_overflow(sum, one);
            let last = pos.ins().trapnz(carry, ir::TrapCode::unwrap_user(3));
            pos.ins().return_(&[next]);

            let flow = Flow::new(&f);
            let mut counts = Counts { intervals: true, joined, ..Default::default() };
            run(&mut f, &flow, &mut counts, &mut 512, true, true);
            assert_eq!(f.layout.inst_block(multiply).is_none(), joined);
            assert_eq!(f.layout.inst_block(add).is_none(), joined || factor == 2);
            assert!(f.layout.inst_block(last).is_some());
        }
    }

    #[test]
    fn mask_identities_require_complete_bit_evidence() {
        let mut f = Function::new();
        let entry = f.dfg.make_block();
        f.layout.append_block(entry);
        let x = f.dfg.append_block_param(entry, I8);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let one = pos.ins().iconst(I8, 1);
        let two = pos.ins().iconst(I8, 2);
        let low = pos.ins().band(x, two);
        let odd = pos.ins().bor(x, one);
        let known = [None, Some(1), Some(2), None, None];
        for (op, value, constant, different) in [
            (Op::Band, low, two, one),
            (Op::Bor, odd, one, two),
        ] {
            for key in [Key::Binary(op, value, constant), Key::Binary(op, constant, value)] {
                assert_eq!(identity(&f, key, &known, Some(&mut 8)), Some(value));
                assert_eq!(identity(&f, key, &known, Some(&mut 0)), None);
                assert_eq!(identity(&f, key, &known, None), None);
            }
            for key in [Key::Binary(op, value, different), Key::Binary(op, x, constant)] {
                assert_eq!(identity(&f, key, &known, Some(&mut 8)), None);
            }
        }
    }

    #[test]
    fn bounds_respect_width_fuel_and_live_flags() {
        for keep in [false, true] {
            let mut f = Function::new();
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let x = f.dfg.append_block_param(entry, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let mask = pos.ins().iconst(I8, 127);
            let low = pos.ins().band(x, mask);
            let two = pos.ins().iconst(I8, 2);
            let (product, ok) = pos.ins().umul_overflow(low, two);
            let first = pos.ins().trapnz(ok, ir::TrapCode::unwrap_user(1));
            let again = pos.ins().trapnz(ok, ir::TrapCode::unwrap_user(2));
            let (sum, overflow) = pos.ins().uadd_overflow(product, two);
            let last = pos.ins().trapnz(overflow, ir::TrapCode::unwrap_user(3));
            if keep {
                pos.ins().return_(&[sum, ok]);
            } else {
                pos.ins().return_(&[sum]);
            }
            assert!(!safe_flag(&f, ok, &mut 1, None));
            assert!(!safe_flag(&f, overflow, &mut 100, None));
            let flow = Flow::new(&f);
            let mut counts = Counts {
                intervals: true,
                ..Default::default()
            };
            run(&mut f, &flow, &mut counts, &mut 512, true, true);
            assert_eq!(counts.proven, 2);
            assert!(f.layout.inst_block(first).is_none());
            assert!(f.layout.inst_block(again).is_none());
            assert!(f.layout.inst_block(last).is_some());
            assert_eq!(f.display().to_string().contains("umul_overflow"), keep);
        }
    }

    #[test]
    fn checked_reuse_requires_agreement_on_every_forwarding_edge() {
        for (enabled, conflict) in [(true, false), (true, true), (false, false)] {
            let mut f = Function::new();
            let [start, join] = std::array::from_fn(|_| {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                block
            });
            let x = f.dfg.append_block_param(start, I64);
            let y = f.dfg.append_block_param(start, I64);
            let arg = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(start);
            let (first, flag) = pos.ins().usub_overflow(x, y);
            let check = pos.ins().trapnz(flag, ir::TrapCode::unwrap_user(1));
            let other = if conflict { y } else { x };
            pos.ins().brif(y, join, &[x.into()], join, &[other.into()]);
            pos.goto_bottom(join);
            let (second, repeated) = pos.ins().usub_overflow(arg, y);
            let again = pos.ins().trapnz(repeated, ir::TrapCode::unwrap_user(2));
            let (reverse, _) = pos.ins().usub_overflow(y, arg);
            pos.ins().return_(&[first, second, reverse, flag, repeated]);
            let flow = Flow::new(&f);
            let mut counts = Counts { joined: enabled, ..Counts::default() };
            run(&mut f, &flow, &mut counts, &mut 512, true, true);
            let reuse = enabled && !conflict;
            assert_eq!(f.dfg.resolve_aliases(second) == first, reuse);
            assert_eq!(f.dfg.resolve_aliases(repeated) == flag, reuse);
            assert_eq!(f.layout.inst_block(again).is_none(), reuse);
            assert!(f.layout.inst_block(check).is_some());
            assert_ne!(f.dfg.resolve_aliases(reverse), first);
        }
    }

    #[test]
    fn low_word_reuse_preserves_flags_and_operand_order() {
        for joined in [false, true] {
            let mut f = Function::new();
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let x = f.dfg.append_block_param(entry, I64);
            let y = f.dfg.append_block_param(entry, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let before = pos.ins().iadd(x, y);
            let (sum, carry) = pos.ins().uadd_overflow(y, x);
            let check = pos.ins().trapnz(carry, ir::TrapCode::unwrap_user(1));
            let (product, overflow) = pos.ins().smul_overflow(x, y);
            let (diff, borrow) = pos.ins().usub_overflow(x, y);
            let mul = pos.ins().imul(y, x);
            let sub = pos.ins().isub(x, y);
            let reverse = pos.ins().isub(y, x);
            pos.ins().return_(&[before, sum, mul, sub, reverse, overflow, borrow]);
            let flow = Flow::new(&f);
            let mut counts = Counts { joined, ..Default::default() };
            run(&mut f, &flow, &mut counts, &mut 512, true, true);
            assert!(f.layout.inst_block(check).is_some());
            assert_ne!(f.dfg.resolve_aliases(sum), before);
            assert_eq!(f.dfg.resolve_aliases(mul) == product, joined);
            assert_eq!(f.dfg.resolve_aliases(sub) == diff, joined);
            assert_ne!(f.dfg.resolve_aliases(reverse), diff);
        }
    }

    #[test]
    fn checked_values_include_the_flag_and_respect_dominance() {
        for enabled in [false, true] {
            let mut f = Function::new();
            let [start, taken, join] = std::array::from_fn(|_| {
                let block = f.dfg.make_block();
                f.layout.append_block(block);
                block
            });
            let x = f.dfg.append_block_param(start, I64);
            let y = f.dfg.append_block_param(start, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(start);
            pos.ins().brif(x, taken, &[], join, &[]);
            pos.goto_bottom(taken);
            let (_, flag) = pos.ins().uadd_overflow(x, y);
            pos.ins().trapnz(flag, ir::TrapCode::unwrap_user(1));
            pos.ins().jump(join, &[]);
            pos.goto_bottom(join);
            let (first, a) = pos.ins().uadd_overflow(x, y);
            let check = pos.ins().trapnz(a, ir::TrapCode::unwrap_user(2));
            let (second, b) = pos.ins().uadd_overflow(y, x);
            let repeat = pos.ins().trapnz(b, ir::TrapCode::unwrap_user(3));
            let (signed, c) = pos.ins().sadd_overflow(x, y);
            let other = pos.ins().trapnz(c, ir::TrapCode::unwrap_user(4));
            pos.ins().return_(&[first, second, signed, a, b]);
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            run(&mut f, &flow, &mut counts, &mut 512, true, enabled);
            assert_eq!(f.dfg.resolve_aliases(second) == first, enabled);
            assert_eq!(f.dfg.resolve_aliases(b) == a, enabled);
            assert_eq!(f.layout.inst_block(repeat).is_none(), enabled);
            assert!(f.layout.inst_block(check).is_some());
            assert!(f.layout.inst_block(other).is_some());
            assert_eq!(counts.repeated_checks, usize::from(enabled));
        }
    }

    #[test]
    fn merging_a_folded_value_keeps_all_edge_and_overflow_uses() {
        let mut f = Function::new();
        let entry = f.dfg.make_block();
        let join = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(join);
        let input = f.dfg.append_block_param(entry, I64);
        let output = f.dfg.append_block_param(join, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let two = pos.ins().iconst(I64, 2);
        let one = pos.ins().iconst(I64, 1);
        let folded = pos.ins().iadd(one, one);
        let a = pos.ins().iadd(input, two);
        let b = pos.ins().iadd(folded, input);
        let (checked, overflow) = pos.ins().uadd_overflow(a, b);
        pos.ins().brif(overflow, join, &[b.into()], join, &[checked.into()]);
        pos.goto_bottom(join);
        pos.ins().return_(&[output]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        run(&mut f, &flow, &mut counts, &mut 128, true, true);
        assert_eq!(f.dfg.resolve_aliases(folded), two);
        assert_eq!(f.dfg.resolve_aliases(b), a);
        assert_eq!(counts.reused, 2);
        assert_eq!(counts.dead, 1);
        assert!(f.display().to_string().contains("uadd_overflow"));
    }

    #[test]
    fn pending_edges_filter_arguments_without_assuming_unknown_branches() {
        for choice in [Some(0), Some(1), None] {
            let mut f = Function::new();
            let [entry, join, yes, no] = [(); 4].map(|_| f.dfg.make_block());
            for block in [entry, join, yes, no] {
                f.layout.append_block(block);
            }
            let input = f.dfg.append_block_param(entry, I8);
            let arg = f.dfg.append_block_param(join, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let zero = pos.ins().iconst(I8, 0);
            let one = pos.ins().iconst(I8, 1);
            let flag = choice.map_or(input, |v| if v == 0 { zero } else { one });
            pos.ins().brif(flag, join, &[one.into()], join, &[zero.into()]);
            pos.goto_bottom(join);
            let last = pos.ins().brif(arg, yes, &[], no, &[]);
            pos.goto_bottom(yes);
            pos.ins().return_(&[one]);
            pos.goto_bottom(no);
            pos.ins().return_(&[zero]);
            let flow = Flow::new(&f);
            let mut counts = Counts { sparse: true, ..Default::default() };
            run(&mut f, &flow, &mut counts, &mut 128, true, true);
            if let Some(taken) = choice {
                assert_eq!(counts.branches, 2);
                assert_eq!(counts.skipped, 1);
                let Data::Jump { destination, .. } = f.dfg.insts[last] else { panic!() };
                assert_eq!(destination.block(&f.dfg.value_lists), if taken == 0 { no } else { yes });
            } else {
                assert_eq!((counts.branches, counts.skipped), (0, 0));
            }
        }
    }

    #[test]
    fn pending_edges_keep_unvisited_loop_latches() {
        let mut f = Function::new();
        let [entry, cold, head, body, end] = [(); 5].map(|_| f.dfg.make_block());
        for b in [entry, cold, head, body, end] {
            f.layout.append_block(b);
        }
        let arg = f.dfg.append_block_param(head, I8);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let one = pos.ins().iconst(I8, 1);
        let zero = pos.ins().iconst(I8, 0);
        pos.ins().brif(one, head, &[one.into()], cold, &[]);
        pos.goto_bottom(cold);
        pos.ins().jump(head, &[one.into()]);
        pos.goto_bottom(head);
        let test = pos.ins().brif(arg, body, &[], end, &[]);
        pos.goto_bottom(body);
        pos.ins().jump(head, &[zero.into()]);
        pos.goto_bottom(end);
        pos.ins().return_(&[arg]);
        let flow = Flow::new(&f);
        let mut counts = Counts { sparse: true, ..Default::default() };
        run(&mut f, &flow, &mut counts, &mut 128, true, true);
        assert_eq!((counts.branches, counts.skipped), (1, 1));
        assert_eq!(f.dfg.insts[test].opcode(), Op::Brif);
    }

    #[test]
    fn joined_ranges_require_complete_edge_coverage() {
        let mut f = Function::new();
        let [entry, join] = [(); 2].map(|_| f.dfg.make_block());
        f.layout.append_block(entry);
        f.layout.append_block(join);
        let x = f.dfg.append_block_param(entry, I8);
        let param = f.dfg.append_block_param(join, I8);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let a = pos.ins().iconst(I8, 4);
        let b = pos.ins().iconst(I8, 12);
        pos.ins().brif(x, join, &[a.into()], join, &[b.into()]);
        pos.goto_bottom(join);
        pos.ins().return_(&[param]);
        let flow = Flow::new(&f);
        let pending = Pending::default();
        // One predecessor and one constant fit. The second arm must
        // never be silently omitted when the remaining fuel runs out.
        assert!(pending.joined(&f, &flow, param, &mut 2).is_none());
        let range = pending.joined(&f, &flow, param, &mut 32).unwrap();
        assert_eq!((range.lo, range.hi, range.ones, range.possible), (4, 12, 4, 12));
        let decide = |cc, v| bounded_compare(
            &f, Key::Compare(cc, param, v), &mut 32, Some((&pending, &flow)),
        );
        assert_eq!(decide(IntCC::Equal, a), None);
        assert_eq!(decide(IntCC::Equal, b), None);
        assert_eq!(decide(IntCC::UnsignedGreaterThan, b), Some(0));
        assert_eq!(decide(IntCC::UnsignedGreaterThanOrEqual, a), Some(1));
    }

    #[test]
    fn forwarded_parameters_require_all_paths_and_reject_cycles() {
        for (cycle, high, safe) in [(false, 12, true), (false, 128, false), (true, 12, false)] {
            let mut f = Function::new();
            let [entry, join, relay, exit] = [(); 4].map(|_| f.dfg.make_block());
            for block in [entry, join, relay, exit] {
                f.layout.append_block(block);
            }
            let cond = f.dfg.append_block_param(entry, I8);
            let x = f.dfg.append_block_param(join, I8);
            let y = f.dfg.append_block_param(relay, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let a = pos.ins().iconst(I8, 1);
            let b = pos.ins().iconst(I8, high);
            let two = pos.ins().iconst(I8, 2);
            pos.ins().brif(cond, join, &[a.into()], join, &[b.into()]);
            pos.goto_bottom(join);
            pos.ins().jump(relay, &[x.into()]);
            pos.goto_bottom(relay);
            let (low, flag) = pos.ins().umul_overflow(y, two);
            if cycle {
                pos.ins().brif(cond, join, &[y.into()], exit, &[]);
            } else {
                pos.ins().jump(exit, &[]);
            }
            pos.goto_bottom(exit);
            pos.ins().return_(&[low]);
            let flow = Flow::new(&f);
            let pending = Pending::default();
            let joins = Some((&pending, &flow));
            assert_eq!(safe_flag(&f, flag, &mut 128, joins), safe);
            assert!(!safe_flag(&f, flag, &mut 3, joins));
            assert!(!safe_flag(&f, flag, &mut 128, None));
        }
    }

    #[test]
    fn range_depth_counts_choices_instead_of_forwarding_blocks() {
        for (inner, outer, safe) in [(127, 126, true), (128, 126, false), (127, 128, false)] {
            let mut f = Function::new();
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let gate = f.dfg.append_block_param(entry, I8);
            let chain: Vec<_> = (0..32).map(|_| f.dfg.make_block()).collect();
            let join = f.dfg.make_block();
            f.layout.append_block(join);
            let choice = f.dfg.append_block_param(join, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let one = pos.ins().iconst(I8, 1);
            let two = pos.ins().iconst(I8, 2);
            let a = pos.ins().iconst(I8, inner);
            let b = pos.ins().iconst(I8, outer);
            pos.ins().brif(gate, join, &[one.into()], join, &[a.into()]);
            let mut block = join;
            let mut arg = choice;
            for &next in chain.iter().rev() {
                f.layout.append_block(next);
                FuncCursor::new(&mut f).at_bottom(block).ins().jump(next, &[arg.into()]);
                arg = f.dfg.append_block_param(next, I8);
                block = next;
            }
            let end = f.dfg.make_block();
            f.layout.append_block(end);
            let last = f.dfg.append_block_param(end, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(block);
            let (_, first) = pos.ins().umul_overflow(arg, two);
            pos.ins().brif(gate, end, &[arg.into()], end, &[b.into()]);
            pos.goto_bottom(end);
            let (result, second) = pos.ins().umul_overflow(last, two);
            pos.ins().return_(&[result]);
            let pending = Pending::default();
            let flow = Flow::new(&f);
            let joins = Some((&pending, &flow));
            assert_eq!(safe_flag(&f, first, &mut 32, joins), inner < 128);
            assert_eq!(safe_flag(&f, second, &mut 32, joins), safe);
            assert!(!safe_flag(&f, second, &mut 4, joins));
            let control = Flow::control_only(&f);
            assert!(!safe_flag(&f, first, &mut 128, Some((&pending, &control))));
        }
    }

    #[test]
    fn live_join_bounds_follow_pending_and_committed_arms() {
        for (constant, sparse, joined, expected) in [
            (false, true, true, 0),
            (true, false, false, 1),
            (true, false, true, 1),
            (true, true, true, 2),
        ] {
            let mut f = Function::new();
            let [entry, join, yes, no] = [(); 4].map(|_| f.dfg.make_block());
            for block in [entry, join, yes, no] {
                f.layout.append_block(block);
            }
            let x = f.dfg.append_block_param(entry, I64);
            let param = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let mask = pos.ins().iconst(I64, 15);
            let masked = pos.ins().band(x, mask);
            let cond = if constant { pos.ins().iconst(I64, 1) } else { x };
            pos.ins().brif(cond, join, &[masked.into()], join, &[x.into()]);
            pos.goto_bottom(join);
            let small = pos.ins().icmp(IntCC::UnsignedLessThanOrEqual, param, mask);
            let branch = pos.ins().brif(small, yes, &[], no, &[]);
            pos.goto_bottom(yes);
            pos.ins().return_(&[mask]);
            pos.goto_bottom(no);
            pos.ins().return_(&[x]);

            let mut budget = 512;
            let settings = || Counts { sparse, joined, bitfacts: true, intervals: true, ..Default::default() };
            let mut first = settings();
            let flow = Flow::new(&f);
            run(&mut f, &flow, &mut first, &mut budget, true, true);
            assert_eq!(first.branches, expected);
            let flow = Flow::control_only(&f);
            assert!(Pending::default().joined(&f, &flow, param, &mut 0).is_none());
            let mut second = settings();
            run(&mut f, &flow, &mut second, &mut budget, true, true);
            assert_eq!(second.branches, usize::from(constant && joined && !sparse));
            if constant && joined {
                let Data::Jump { destination, .. } = f.dfg.insts[branch] else { panic!() };
                assert_eq!(destination.block(&f.dfg.value_lists), yes);
            } else {
                assert_eq!(f.dfg.insts[branch].opcode(), Op::Brif);
            }
        }
    }

    #[test]
    fn only_rebuilt_flow_excludes_the_dead_predecessor() {
        let mut f = Function::new();
        let [entry, live, dead, join, yes, no] = [(); 6].map(|_| f.dfg.make_block());
        for block in [entry, live, dead, join, yes, no] {
            f.layout.append_block(block);
        }
        let param = f.dfg.append_block_param(join, I8);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let x = pos.ins().iconst(I8, 255);
        let y = pos.ins().iconst(I8, 1);
        let less = pos.ins().icmp(IntCC::UnsignedLessThan, x, y);
        let wide = pos.ins().uextend(I64, less);
        let first = pos.ins().brif(wide, dead, &[], live, &[]);
        pos.goto_bottom(live);
        pos.ins().jump(join, &[x.into()]);
        pos.goto_bottom(dead);
        pos.ins().jump(join, &[y.into()]);
        pos.goto_bottom(join);
        let match_x = pos.ins().icmp(IntCC::Equal, param, x);
        let second = pos.ins().brif(match_x, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        pos.ins().return_(&[x]);
        pos.goto_bottom(no);
        pos.ins().return_(&[y]);

        let mut budget = 256;
        for (inst, target) in [(first, live), (second, yes)] {
            let flow = Flow::new(&f);
            let mut counts = Counts::default();
            run(&mut f, &flow, &mut counts, &mut budget, true, true);
            assert_eq!(counts.branches, 1);
            let Data::Jump { destination, .. } = f.dfg.insts[inst] else { panic!() };
            assert_eq!(destination.block(&f.dfg.value_lists), target);
        }
    }

    #[test]
    fn join_requires_agreement_and_preserves_integer_width() {
        for same in [false, true] {
            let mut f = Function::new();
            let [start, join] = [(); 2].map(|_| f.dfg.make_block());
            f.layout.append_block(start);
            f.layout.append_block(join);
            let flag = f.dfg.append_block_param(start, I8);
            let arg = f.dfg.append_block_param(join, I8);
            let mut pos = FuncCursor::new(&mut f).at_bottom(start);
            let a = pos.ins().iconst(I8, 255);
            let b = pos.ins().iconst(I8, if same { 255 } else { 1 });
            pos.ins().brif(flag, join, &[a.into()], join, &[b.into()]);
            pos.goto_bottom(join);
            let one = pos.ins().iconst(I8, 1);
            let signed = pos.ins().icmp(IntCC::SignedLessThan, arg, one);
            let unsigned = pos.ins().icmp(IntCC::UnsignedLessThan, arg, one);
            let sum = pos.ins().iadd(arg, one);
            pos.ins().return_(&[signed, unsigned, sum]);
            let flow = Flow::new(&f);
            let mut c = Counts::default();
            let mut budget = 100;
            run(&mut f, &flow, &mut c, &mut budget, true, true);
            assert_eq!(c.folded, if same { 3 } else { 0 });
            if same {
                for (v, n) in [(signed, 1), (unsigned, 0), (sum, 0)] {
                    let ir::ValueDef::Result(i, _) = f.dfg.value_def(f.dfg.resolve_aliases(v))
                    else {
                        panic!()
                    };
                    assert!(matches!(key(&f,i,true,true),Some(Key::Constant(I8,m)) if n==m));
                }
            }
        }
    }

    #[test]
    fn reuse_requires_dominance_and_keeps_checked_operations() {
        let mut f = Function::new();
        let [start, yes, no] = [(); 3].map(|_| f.dfg.make_block());
        for b in [start, yes, no] {
            f.layout.append_block(b)
        }
        let x = f.dfg.append_block_param(start, I64);
        let y = f.dfg.append_block_param(start, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(start);
        let (live, _) = pos.ins().uadd_overflow(x, y);
        let dead = pos.ins().imul(x, y);
        pos.ins().isub(dead, y);
        pos.ins().brif(x, yes, &[], no, &[]);
        pos.goto_bottom(yes);
        let z = pos.ins().iadd(y, x);
        let a = pos.ins().isub(z, y);
        pos.ins().return_(&[a]);
        pos.goto_bottom(no);
        let b = pos.ins().isub(live, y);
        let (_, overflow) = pos.ins().uadd_overflow(x, y);
        pos.ins().trapnz(overflow, ir::TrapCode::unwrap_user(1));
        pos.ins().return_(&[b]);
        let flow = Flow::new(&f);
        let mut counts = Counts::default();
        let before = f.display().to_string();
        let mut budget = 1;
        assert_eq!(run(&mut f, &flow, &mut counts, &mut budget, true, true), "budget");
        assert_eq!(f.display().to_string(), before);
        budget = 100;
        run(&mut f, &flow, &mut counts, &mut budget, true, true);
        assert_eq!(counts.dead, 3);
        assert_eq!(counts.reused, 1);
        assert_eq!(f.dfg.resolve_aliases(z), live);
        assert_ne!(f.dfg.resolve_aliases(a), f.dfg.resolve_aliases(b));
        assert!(f.display().to_string().contains("trapnz"));
    }
}
