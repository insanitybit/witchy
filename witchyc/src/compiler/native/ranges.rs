//! Eliminate redundant native checks after inlining. Every fact is an affine
//! expression known to be nonnegative in mathematical integers. Values are
//! unsigned 64-bit SSA names, never source names or reloaded memory. At joins
//! only facts from the immediate dominator survive. New facts about block
//! parameters require a separate proof covering every incoming edge.
mod choices;
mod edges;
mod offsets;
mod tables;
pub(super) use offsets::Offset;
pub(super) use tables::Tables;
use cranelift_codegen::ir::{
    Block, Function, InstructionData as Data, Opcode as Op, Value, ValueDef, condcodes::IntCC, types::I64,
};
use smallvec::{SmallVec, smallvec};
use std::collections::BTreeMap;

// Count edges, not predecessor blocks. In particular, the two arms of
// one branch may supply different tuples to the same destination.
#[derive(Clone, Default)]
struct BlockInfo {
    incoming: usize,
    parent: Option<Block>,
    seen: bool,
    backward: bool,
    // How many joins still need the facts available at this dominator?
    users: usize,
    // Before a single-predecessor block is visited this holds its input.
    // Afterwards it can hold the output needed by later dominated joins.
    snapshot: Option<Box<Facts>>,
    has_output: bool,
}

type Graph = cranelift_codegen::entity::SecondaryMap<Block, BlockInfo>;

const MAX: i128 = u64::MAX as i128;
#[derive(Clone, Default, Debug)]
struct Form {
    offset: i128,
    // Most checks relate one index to a constant or two SSA names.
    // Keep those forms inline when branching or translating a join.
    terms: SmallVec<[(Value, i32); 2]>,
}

impl Form {
    fn constant(offset: i128) -> Self {
        Self {
            offset,
            terms: smallvec![],
        }
    }
    fn combine(&self, other: &Self, sign: i32) -> Option<Self> {
        let mut result = self.clone();
        result.offset += other.offset * i128::from(sign);
        if result.offset.abs() > 1 << 84 {
            return None;
        }
        for &(v, c) in &other.terms {
            if let Some((_, k)) = result.terms.iter_mut().find(|(name, _)| *name == v) {
                *k += c * sign;
                if k.abs() > 1024 {
                    return None;
                }
            } else {
                result.terms.push((v, c * sign));
            }
        }
        result.terms.retain(|(_, k)| *k != 0);
        (result.terms.len() <= 12).then_some(result)
    }
    fn minus(&self, rhs: &Self) -> Option<Self> {
        self.combine(rhs, -1)
    }
    fn nonnegative(&self) -> bool {
        self.offset
            + self
                .terms
                .iter()
                .map(|&(_, c)| i128::from(c.min(0)) * MAX)
                .sum::<i128>()
            >= 0
    }
}

#[derive(Clone, Default)]
struct Facts {
    // Keep bounded path facts contiguous. Branch snapshots are common
    // and most lookups name a value defined just a few operations ago.
    forms: Vec<(Value, Form)>,
    bounds: Vec<Form>,
    safe: SmallVec<[Value; 4]>,
    single_fact: bool,
    directed: bool,
}

impl Facts {
    fn remember(&mut self, v: Value, form: Form) {
        // A checked operation can be visited at its definition and
        // again after its flag check. Preserve the distinct-value cap.
        if let Some((_, old)) = self.forms.iter_mut().rev().find(|(name, _)| *name == v) {
            *old = form;
        } else {
            self.forms.push((v, form));
        }
    }

    fn mark_safe(&mut self, flag: Value) {
        if !self.safe.contains(&flag) {
            self.safe.push(flag);
        }
    }

    // Both facts refer to one SSA value. They apply on the successful
    // path only and use the same snapshot limits as branch inequalities.
    fn interval(&mut self, value: Value, low: u64, high: u64) {
        if low > high || self.bounds.len() > 22 {
            return;
        }
        if low > 0 {
            self.bounds.push(Form { offset: -i128::from(low), terms: smallvec![(value, 1)] });
        }
        if high < u64::MAX {
            self.bounds.push(Form { offset: i128::from(high), terms: smallvec![(value, -1)] });
        }
    }

    // An upper bound intrinsic to the SSA definition is available even
    // after inlining or when all the path-specific slots are occupied.
    // Inspect one operation and its immediate operands only. Narrowing
    // through a signed extension or a wrapping arithmetic op is invalid.
    fn ceiling(f: &Function, word: Value) -> u64 {
        let dfg = &f.dfg;
        let ValueDef::Result(i, 0) = dfg.value_def(word) else {
            return u64::MAX;
        };
        if dfg.value_type(word) != I64 {
            return u64::MAX;
        }
        let constant = |v| {
            let ValueDef::Result(i, 0) = dfg.value_def(dfg.resolve_aliases(v)) else {
                return None;
            };
            match dfg.insts[i] {
                Data::UnaryImm { opcode: Op::Iconst, imm } => Some(imm.bits() as u64),
                _ => None,
            }
        };
        match dfg.insts[i] {
            Data::Unary { opcode: Op::Uextend, arg } => {
                // Scalar comparisons produce zero or one. Vector masks
                // use all bits and cannot be extended to an I64 here.
                if let ValueDef::Result(source, 0) = dfg.value_def(dfg.resolve_aliases(arg))
                    && matches!(dfg.insts[source].opcode(), Op::Icmp | Op::Fcmp)
                {
                    return 1;
                }
                u64::MAX >> (64 - dfg.value_type(arg).bits())
            }
            // A product by a multiple of 2^k has at least k zero low
            // bits even after wrapping. This bounds the low word. The
            // multiplier's own overflow flag remains independent.
            Data::Binary { opcode: Op::Imul | Op::UmulOverflow, args: [a, b] } => {
                constant(b).or_else(|| constant(a))
                    .map(|n| (n & n.wrapping_neg()).wrapping_neg())
                    .unwrap_or(u64::MAX)
            }
            Data::Binary { opcode: Op::Ishl, args: [_, amount] } => {
                u64::MAX << constant(amount).filter(|&n| n < 64).unwrap_or(0)
            }
            Data::Binary { opcode: Op::Band | Op::Umin, args: [a, b] } => {
                constant(b).or_else(|| constant(a)).unwrap_or(u64::MAX)
            }
            Data::Binary { opcode: Op::Ushr, args: [_, amount] } => {
                u64::MAX >> constant(amount).filter(|&n| n < 64).unwrap_or(0)
            }
            Data::Binary { opcode: Op::Urem, args: [_, divisor] } => {
                constant(divisor).and_then(|n| n.checked_sub(1)).unwrap_or(u64::MAX)
            }
            _ => u64::MAX,
        }
    }

    // A mask is at most either input. On the continuation of unsigned
    // remainder the result is strictly below the divisor. Try this only
    // for a missing upper bound, so unrelated bit operations never fill
    // the path's fact table. Substitute once, without recursive expansion.
    fn operand_bound(&self, f: &Function, goal: &Form) -> bool {
        goal.terms.iter().any(|&(v, coefficient)| {
            if coefficient != -1 || f.dfg.value_type(v) != I64 {
                return false;
            }
            let ValueDef::Result(i, 0) = f.dfg.value_def(v) else { return false };
            let Data::Binary { opcode, args: [a, b] } = f.dfg.insts[i] else { return false };
            let proves = |operand, strict: bool| {
                let mut rest = goal.clone();
                rest.terms.retain(|(word, _)| *word != v);
                rest.offset += i128::from(strict);
                rest.minus(&self.form(f, operand)).is_some_and(|g| self.proves(&g))
            };
            match opcode {
                Op::Band => proves(a, false) || proves(b, false),
                Op::Urem => proves(b, true),
                _ => false,
            }
        })
    }

    fn proves_range(&self, f: &Function, goal: &Form) -> bool {
        if self.proves(goal) {
            return true;
        }
        if !self.directed || goal.terms.len() > 4 {
            return false;
        }
        // Positive terms cannot hurt an unsigned lower bound.
        (goal.offset >= 0 && goal.offset + goal.terms.iter().filter(|(_, c)| *c < 0)
            .map(|&(v, c)| i128::from(c) * i128::from(Self::ceiling(f, v)))
            .sum::<i128>() >= 0) || self.operand_bound(f, goal)
    }

    fn limits(&self, f: &Function, word: Value) -> Option<(u64, u64)> {
        // Evaluate a small affine expression over the independently
        // known limits of its terms. Do not treat a relation between
        // several unknowns as an absolute bound on either one.
        let form = self.form(f, word);
        if form.terms.len() > 4 {
            return None;
        }
        let (mut low, mut high) = (form.offset, form.offset);
        for (term, factor) in form.terms {
            let (mut min, mut max) = (0, i128::from(Self::ceiling(f, term)));
            for fact in &self.bounds {
                match fact.terms.as_slice() {
                    [(v, 1)] if *v == term => min = min.max(-fact.offset),
                    [(v, -1)] if *v == term => max = max.min(fact.offset),
                    _ => {}
                }
            }
            if min > max {
                return None;
            }
            let a = min * i128::from(factor);
            let b = max * i128::from(factor);
            low += a.min(b);
            high += a.max(b);
        }
        Some((u64::try_from(low.max(0)).ok()?, u64::try_from(high.min(MAX)).ok()?))
    }

    fn product(&mut self, f: &Function, i: cranelift_codegen::ir::Inst) {
        let results = f.dfg.inst_results(i);
        if f.dfg.value_type(results[0]) != I64 || self.safe.len() >= 64 {
            return;
        }
        let args = f.dfg.inst_args(i);
        if let Some((a, b)) = self.limits(f, args[0])
            && let Some((c, d)) = self.limits(f, args[1])
            && a <= b
            && c <= d
            && let Some(high) = b.checked_mul(d)
        {
            self.mark_safe(results[1]);
            self.interval(results[0], a * c, high);
        }
    }

    fn proves(&self, goal: &Form) -> bool {
        self.derive(goal, if self.single_fact { 1 } else { 3 }, &mut 32)
    }

    // Each step subtracts a known nonnegative expression. Prefer facts
    // cancelling negative coefficients. A failed search leaves the check.
    fn derive(&self, goal: &Form, depth: usize, fuel: &mut usize) -> bool {
        if goal.nonnegative() {
            return true;
        }
        if depth == 0 {
            return false;
        }
        for fact in self.bounds.iter().rev() {
            if *fuel == 0 {
                break;
            }
            // Subtracting an unrelated lower bound creates another
            // unknown and can spend the entire search on its siblings.
            // With interprocedural ranges, follow only facts cancelling
            // at least part of an existing coefficient. Both directions
            // matter for inequalities such as lo <= index < limit.
            let overlaps = |positive| fact.terms.iter().any(|&(v, k)| {
                (k > 0) == positive && goal.terms.iter().any(|&(x, n)| x == v && (n > 0) == positive)
            });
            // A bound such as m >= n can establish m >= 4 via n >= 4.
            // It has no constant term of its own. Use this step only
            // when the goal still needs a positive lower bound.
            let lower = fact.offset < 0 && (!self.directed || overlaps(true))
                || self.directed && goal.offset < 0 && fact.offset == 0 && overlaps(true);
            if !lower && !overlaps(false) {
                continue;
            }
            *fuel -= 1;
            if let Some(rest) = goal.minus(fact)
                && self.derive(&rest, depth - 1, fuel)
            {
                return true;
            }
        }
        false
    }
    fn form(&self, f: &Function, v: Value) -> Form {
        let v = f.dfg.resolve_aliases(v);
        if let Some((_, form)) = self.forms.iter().rev().find(|(name, _)| *name == v) {
            return form.clone();
        }
        if let ValueDef::Result(i, 0) = f.dfg.value_def(v)
            && let Data::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } = f.dfg.insts[i]
        {
            return Form::constant(i128::from(imm.bits() as u64));
        }
        Form {
            offset: 0,
            terms: smallvec![(v, 1)],
        }
    }
    fn comparison(f: &Function, v: Value) -> Option<(IntCC, [Value; 2])> {
        let mut v = f.dfg.resolve_aliases(v);
        for _ in 0..4 {
            let ValueDef::Result(i, 0) = f.dfg.value_def(v) else {
                return None;
            };
            match f.dfg.insts[i] {
                Data::Unary { opcode: Op::Uextend, arg } => v = f.dfg.resolve_aliases(arg),
                Data::IntCompare { cond, args, .. } if f.dfg.value_type(args[0]) == I64 => {
                    return Some((cond, args));
                }
                _ => return None,
            }
        }
        None
    }

    fn condition(&self, f: &Function, v: Value, truth: bool) -> Option<Form> {
        let (cond, [a, b]) = Self::comparison(f, v)?;
        self.inequality(f, cond, a, b, truth)
    }

    fn inequality(&self, f: &Function, cond: IntCC, a: Value, b: Value, truth: bool) -> Option<Form> {
        let (a, b) = (self.form(f, a), self.form(f, b));
        use IntCC::*;
        // Zero is the unsigned lower bound, so != 0 is strict positivity.
        if (cond == NotEqual && truth) || (cond == Equal && !truth) {
            let zero = |x: &Form| x.terms.is_empty() && x.offset == 0;
            let other = if zero(&a) {
                b
            } else if zero(&b) {
                a
            } else {
                return None;
            };
            return other.minus(&Form::constant(1));
        }
        let mut diff = match cond {
            UnsignedLessThan | UnsignedLessThanOrEqual => b.minus(&a)?,
            UnsignedGreaterThan | UnsignedGreaterThanOrEqual => a.minus(&b)?,
            _ => return None,
        };
        if !truth {
            diff = Form::default().minus(&diff)?;
        }
        if truth == matches!(cond, UnsignedLessThan | UnsignedGreaterThan) {
            diff.offset -= 1;
        }
        Some(diff)
    }

    fn equal(&self, f: &Function, flag: Value) -> bool {
        if !self.directed || self.bounds.is_empty() {
            return false;
        }
        let Some((IntCC::NotEqual, [a, b])) = Self::comparison(f, flag) else {
            return false;
        };
        let (a, b) = (self.form(f, a), self.form(f, b));
        a.minus(&b).is_some_and(|goal| self.proves_range(f, &goal))
            && b.minus(&a).is_some_and(|goal| self.proves_range(f, &goal))
    }

    // Equality is two inequalities. Neither half alone can prove that
    // a trap testing inequality is redundant. Record both only along
    // the edge where equality was established, using the exact SSA
    // operands so a later load of a changed length is unrelated.
    fn assume(&mut self, f: &Function, v: Value, truth: bool) {
        if self.bounds.len() >= 24 {
            return;
        }
        let Some((cond, [a, b])) = Self::comparison(f, v) else { return };
        if matches!((cond, truth), (IntCC::Equal, true) | (IntCC::NotEqual, false)) {
            if self.directed && self.bounds.len() <= 22
                && let Some(diff) = self.form(f, a).minus(&self.form(f, b))
                && !diff.terms.is_empty()
                && let Some(reverse) = Form::default().minus(&diff)
            {
                self.bounds.extend([diff, reverse]);
            }
        } else if let Some(bound) = self.inequality(f, cond, a, b, truth) {
            self.bounds.push(bound);
        }
    }

    // A zero-extended mask has no bits above the source width. Intersection
    // (including m & (m - 1)) cannot introduce any new set bits.
    fn width(f: &Function, flow: &super::alias::Flow, v: Value, depth: usize) -> u32 {
        let v = flow.resolved(f, v);
        if depth > 4 {
            return 64;
        }
        if let ValueDef::Result(i, 0) = f.dfg.value_def(v) {
            let args = f.dfg.inst_args(i);
            match f.dfg.insts[i].opcode() {
                Op::Uextend => return f.dfg.value_type(args[0]).bits(),
                Op::Band | Op::Bor | Op::Bxor => {
                    let left = Self::width(f, flow, args[0], depth + 1);
                    let right = Self::width(f, flow, args[1], depth + 1);
                    return if f.dfg.insts[i].opcode() == Op::Band {
                        left.min(right)
                    } else {
                        left.max(right)
                    };
                }
                // Combining mask pieces with lo | (hi << 16) cannot
                // introduce a bit beyond the shifted high piece or lo.
                Op::Ishl => {
                    let shift = f.dfg.resolve_aliases(args[1]);
                    if let ValueDef::Result(k, 0) = f.dfg.value_def(shift)
                        && let Data::UnaryImm {
                            opcode: Op::Iconst,
                            imm,
                        } = f.dfg.insts[k]
                        && (0..64).contains(&imm.bits())
                    {
                        return (Self::width(f, flow, args[0], depth + 1) + imm.bits() as u32)
                            .min(64);
                    }
                }
                _ => {}
            }
        }
        64
    }

    // Check every incoming edge, including all continues. A self-edge
    // masked by AND preserves any high-zero prefix proved at entry.
    fn mask_width(f: &Function, flow: &super::alias::Flow, arg: Value) -> u32 {
        let dfg = &f.dfg;
        let value = |v| flow.resolved(f, v);
        let v = value(arg);
        let ValueDef::Param(block, index) = dfg.value_def(v) else {
            return Self::width(f, flow, v, 0);
        };
        if Some(block) == f.layout.entry_block() {
            return 64;
        }
        let mut width = 0;
        for edge in flow.cfg.pred_iter(block) {
            for call in
                dfg.insts[edge.inst].branch_destination(&dfg.jump_tables, &dfg.exception_tables)
            {
                if call.block(&dfg.value_lists) != block {
                    continue;
                }
                let Some(input) = call
                    .args(&dfg.value_lists)
                    .nth(index)
                    .and_then(|a| a.as_value())
                else {
                    return 64;
                };
                let input = value(input);
                if input == v {
                    continue;
                }
                if let ValueDef::Result(op, 0) = dfg.value_def(input)
                    && dfg.insts[op].opcode() == Op::Band
                    && dfg.inst_args(op).iter().any(|&a| value(a) == v)
                {
                    continue;
                }
                width = width.max(Self::width(f, flow, input, 0));
            }
        }
        if width == 0 { 64 } else { width }
    }

    fn trailing(
        &mut self,
        f: &Function,
        i: cranelift_codegen::ir::Inst,
        flow: &super::alias::Flow,
    ) {
        let result = f.dfg.inst_results(i)[0];
        if self.bounds.len() >= 24 || f.dfg.value_type(result) != I64 {
            return;
        }
        let arg = f.dfg.inst_args(i)[0];
        let positive = self
            .form(f, arg)
            .minus(&Form::constant(1))
            .is_some_and(|g| self.proves(&g));
        // ctz(0) returns 64 even when the input originated in a narrow mask.
        let upper = if positive {
            Self::mask_width(f, flow, arg) - 1
        } else {
            64
        };
        self.bounds.push(Form {
            offset: i128::from(upper),
            terms: smallvec![(result, -1)],
        });
    }

    fn arithmetic(&mut self, f: &Function, i: cranelift_codegen::ir::Inst, checked: bool) {
        let results = f.dfg.inst_results(i);
        if self.forms.len() >= 48 || f.dfg.value_type(results[0]) != I64 {
            return;
        }
        let args = f.dfg.inst_args(i);
        let (a, b) = (self.form(f, args[0]), self.form(f, args[1]));
        let add = matches!(f.dfg.insts[i].opcode(), Op::UaddOverflow | Op::Iadd);
        let Some(result) = a.combine(&b, if add { 1 } else { -1 }) else {
            return;
        };
        // A successful check proves the mathematical operation in range
        // for the rest of this path. E.g. after checking (cursor + width),
        // every smaller nonnegative offset also fits. Keep the inequality
        // as well as the equality between the low word and its expression.
        let limit = if add { Form::constant(MAX).minus(&result) } else { Some(result.clone()) };
        if checked || limit.as_ref().is_some_and(|g| self.proves_range(f, g)) {
            if checked && self.bounds.len() < 24 && let Some(bound) = limit {
                self.bounds.push(bound);
            }
            self.remember(results[0], result);
            if let Some(&flag) = results.get(1) {
                self.mark_safe(flag);
            }
        }
    }
}

// An unsigned cursor starting at a stable limit and decreasing without
// wrap on every latch remains at most that limit. This also bounds any
// other index proven strictly below the cursor. Check the actual SSA
// arguments, using only the header comparison, never a check we may
// remove or a fact learned on the initial entry to the loop.
fn descending_bound(
    f: &Function,
    flow: &super::alias::Flow,
    header: Block,
    graph: &Graph,
    budget: &mut usize,
) -> Option<(Value, Value)> {
    let dfg = &f.dfg;
    let count = graph[header].incoming;
    if count > 8 || Some(header) == f.layout.entry_block() {
        return None;
    }
    let branch = &dfg.insts[f.layout.last_inst(header)?];
    let Data::Brif { arg, .. } = *branch else { return None };
    let raw = Facts::default();
    let guarded = |(arm, call): (usize, &cranelift_codegen::ir::BlockCall)| {
        let body = call.block(&dfg.value_lists);
        if graph[body].incoming != 1 || body == header || Some(body) == f.layout.entry_block() {
            return None;
        }
        // With only one positive term, all remaining unsigned terms
        // can only raise the minimum required value of the cursor.
        let guard = raw.condition(f, arg, arm == 0)?;
        let mut positive = guard.terms.iter().filter(|(_, c)| *c > 0);
        let &(cursor, 1) = positive.next()? else { return None };
        if guard.offset >= 0 || positive.next().is_some() {
            return None;
        }
        let ValueDef::Param(owner, slot) = dfg.value_def(cursor) else { return None };
        if owner != header || slot >= 16 || !flow.domtree.block_dominates(header, body) {
            return None;
        }
        let mut limit = None;
        let mut latch = false;
        let mut checked = 0;
        for edge in flow.cfg.pred_iter(header) {
            let data = &dfg.insts[edge.inst];
            if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                return None;
            }
            for target in data.branch_destination(&dfg.jump_tables, &dfg.exception_tables) {
                if target.block(&dfg.value_lists) != header {
                    continue;
                }
                checked += 1;
                let value = dfg.resolve_aliases(target.args(&dfg.value_lists).nth(slot)?.as_value()?);
                let owner = match dfg.value_def(value) {
                    ValueDef::Param(block, _) => block,
                    ValueDef::Result(inst, _) => f.layout.inst_block(inst)?,
                    _ => return None,
                };
                if owner != header && flow.domtree.block_dominates(owner, header) {
                    if limit.replace(value).is_some_and(|old| old != value) {
                        return None;
                    }
                    continue;
                }
                let ValueDef::Result(inst, 0) = dfg.value_def(value) else { return None };
                if !matches!(dfg.insts[inst].opcode(), Op::Isub | Op::UsubOverflow)
                    || !flow.domtree.block_dominates(body, edge.block)
                {
                    return None;
                }
                let args = dfg.inst_args(inst);
                let stride = raw.form(f, args[1]);
                if dfg.resolve_aliases(args[0]) != cursor || !stride.terms.is_empty()
                    || !(1..=-guard.offset).contains(&stride.offset)
                {
                    return None;
                }
                latch = true;
            }
        }
        (latch && checked == count).then_some((limit?, cursor))
    };
    *budget = budget.checked_sub(2 * count)?;
    branch.branch_destination(&dfg.jump_tables, &dfg.exception_tables).iter().enumerate().find_map(guarded)
}

#[cfg(test)]
fn eliminate(f: &mut Function) {
    let flow = super::alias::Flow::new(f);
    eliminate_with(f, &flow, "", &mut 65536, &mut 65536, &[], false);
}

#[cfg(test)]
fn eliminate_with(
    f: &mut Function, flow: &super::alias::Flow, mode: &str, descending_budget: &mut usize,
    choice_budget: &mut usize, bounds: &[(Value, u64, u64)], call_ranges: bool,
) {
    let mut join_budget = *choice_budget;
    eliminate_with_tables(f, flow, mode, descending_budget, choice_budget, &mut join_budget, bounds, call_ranges,
        &Tables::default(), &[], &Relations::default());
}

// Two independent guarantees meet after a checked accessor is inlined.
// The index originated at one particular load. The other word must still
// be a direct, full-width read of the same shared entry descriptor.
#[derive(Default)]
pub(super) struct Relations {
    pub elements: Vec<(Value, u64)>,
    pub fields: Vec<(Value, u32, u64, u64)>,
}

impl Relations {
    fn interval(&self, f: &Function, flow: &super::alias::Flow, i: cranelift_codegen::ir::Inst) -> Option<(u64, u64)> {
        let d = &f.dfg;
        let value = d.first_result(i);
        if self.fields.is_empty() || d.value_type(value) != I64 { return None }
        if let Some(&(_, high)) = self.elements.iter().find(|(v, _)| *v == value) {
            return Some((0, high));
        }
        let Data::Load { opcode: Op::Load, arg, offset, flags } = d.insts[i] else { return None };
        let mode = d.mem_flags[flags].with_alias_region(None);
        if mode != cranelift_codegen::ir::MemFlagsData::new()
            && mode != cranelift_codegen::ir::MemFlagsData::new().with_notrap() { return None }
        let (base, _, delta) = super::regions::direct_place(f, Some(flow), arg)?;
        let position = u32::try_from(delta.checked_add(offset.into())?).ok()?;
        self.fields.iter().find_map(|&(v, field, low, high)| {
            (base == v && field == position).then_some((low, high))
        })
    }
}

// Local to this lowering. Recheck both operands at the original trap
// after inlining. In particular, a previous version of the descriptor
// length does not establish the current destination extent.
pub(super) struct Lookup {
    pub trap: cranelift_codegen::ir::Inst,
    pub index: Value,
    pub len: Value,
    pub high: u64,
}

impl Lookup {
    fn safe(&self, f: &Function, facts: &Facts, flag: Value) -> bool {
        let d = &f.dfg;
        let ValueDef::Result(i, 0) = d.value_def(flag) else { return false };
        let Data::IntCompare { cond: IntCC::UnsignedGreaterThanOrEqual, args: [index, len], .. } =
            d.insts[i] else { return false };
        if d.resolve_aliases(index) != d.resolve_aliases(self.index)
            || d.resolve_aliases(len) != d.resolve_aliases(self.len)
        {
            return false;
        }
        let need = Form::constant(i128::from(self.high) + 1);
        facts.form(f, len).minus(&need).is_some_and(|goal| facts.proves_range(f, &goal))
    }
}

pub(super) fn eliminate_with_tables(
    f: &mut Function, flow: &super::alias::Flow, mode: &str, descending_budget: &mut usize,
    choice_budget: &mut usize, join_budget: &mut usize, bounds: &[(Value, u64, u64)], call_ranges: bool, tables: &Tables, lookups: &[Lookup],
    relations: &Relations,
) {
    let dfg = &f.dfg;
    let lookup = *choice_budget > 0 && (tables.available(f) || !relations.fields.is_empty());
    if dfg.num_blocks() > 4096 {
        return;
    }
    let guards = f.layout.blocks().any(|b| f.layout.block_insts(b).any(|i|
        dfg.insts[i].opcode() == Op::Trapnz
        || ((lookup || !bounds.is_empty()) && dfg.insts[i].opcode() == Op::Brif)
    ));
    if !guards && (*choice_budget == 0 || dfg.num_insts() > (*join_budget).min(768)
        || matches!(mode, "no-guards" | "no-joins" | "no-dispatch")
        || !f.layout.blocks().any(|b| {
            let Some(i) = f.layout.last_inst(b) else { return false };
            let Data::Brif { arg, .. } = dfg.insts[i] else { return false };
            Facts::comparison(f, arg).is_some_and(|(_, args)| args.iter().any(|&v| {
                matches!(dfg.value_def(dfg.resolve_aliases(v)), ValueDef::Param(owner, _)
                    if Some(owner) != f.layout.entry_block())
            }))
        }))
    {
        return;
    }
    let explain = std::env::var_os("WITCHY_NATIVE_RANGE_REPORT").is_some();
    // Bound both the number of snapshots and the number of proof
    // searches. Skip before mutating the function on budget exhaustion.
    let mut remaining = 65536usize;
    let mut graph = Graph::new();
    graph.resize(dfg.num_blocks());
    for b in f.layout.blocks() {
        graph[b].seen = true;
        // Only a terminator has successors. When even the allocated
        // instruction count fits, avoid walking every instruction twice.
        if dfg.num_insts() > 8192 {
            for (local, i) in f.layout.block_insts(b).enumerate() {
                if local >= 8192 || remaining == 0 {
                    if explain {
                        eprintln!("{} range budget exceeded at {b} {i}", f.name);
                    }
                    return;
                }
                remaining -= 1;
            }
        }
        let Some(i) = f.layout.last_inst(b) else { continue };
        for call in dfg.insts[i].branch_destination(&dfg.jump_tables, &dfg.exception_tables) {
            let slot = &mut graph[call.block(&dfg.value_lists)];
            slot.incoming += 1;
            slot.backward |= slot.seen;
        }
    }
    // Keep a single snapshot per dominator of a merge. Never use a
    // predecessor-specific fact as a loop invariant.
    let mut forward = false;
    if mode != "no-joins" {
        for block in f.layout.blocks() {
            if graph[block].incoming > 1 && let Some(parent) = flow.domtree.idom(block) {
                graph[block].parent = Some(parent);
                graph[parent].users += 1;
                forward |= !graph[block].backward && graph[block].incoming <= 8
                    && !dfg.block_params(block).is_empty();
            }
        }
    }
    // Even without a forward join, a branch on a loop parameter can
    // follow from a comparison dominating the header and the current
    // iteration's bound. Charge that walk to the same module budget.
    let mut edges = if forward && *join_budget > 0 && mode != "no-guards" {
        edges::Edges::collect(f, flow, &graph, join_budget)
    } else {
        if !guards {
            *join_budget -= dfg.num_insts();
        }
        edges::Edges::default()
    };
    // Candidate invariant: limit >= cursor at entry to a merge. Loop
    // simplification may have replaced one column with its dominating
    // seed. Use that exact SSA definition on every edge. A calculation
    // local to the header cannot be assumed on an incoming edge. Facts
    // following a successful check are legitimate induction hypotheses:
    // on a first failing execution all earlier checks succeeded.
    #[derive(Clone, Copy)]
    enum Input {
        Column(usize),
        Fixed(Value),
    }
    let mut candidates = BTreeMap::new();
    for b in f.layout.blocks().filter(|&b| mode != "no-induction" && graph[b].parent.is_some()) {
        if Some(b) == f.layout.entry_block() {
            continue;
        }
        for trap in f.layout.block_insts(b) {
            if dfg.insts[trap].opcode() != Op::Trapnz {
                continue;
            }
            let flag = dfg.resolve_aliases(dfg.inst_args(trap)[0]);
            let ValueDef::Result(op, 1) = dfg.value_def(flag) else {
                continue;
            };
            if dfg.insts[op].opcode() != Op::UsubOverflow || f.layout.inst_block(op) != Some(b) {
                continue;
            }
            let input = |v| {
                let value = dfg.resolve_aliases(v);
                let owner = match dfg.value_def(value) {
                    ValueDef::Param(owner, index) if owner == b => return Some(Input::Column(index)),
                    ValueDef::Param(owner, _) => owner,
                    ValueDef::Result(inst, _) => f.layout.inst_block(inst)?,
                    ValueDef::Union(..) => return None,
                };
                (owner != b && flow.domtree.block_dominates(owner, b)).then_some(Input::Fixed(value))
            };
            let args = dfg.inst_args(op);
            if dfg.value_type(args[0]) != I64 {
                continue;
            }
            if let (Some(limit), Some(cursor)) = (input(args[0]), input(args[1]))
                && !matches!((limit, cursor), (Input::Fixed(_), Input::Fixed(_)))
            {
                candidates.insert(b, (trap, limit, cursor, 0usize));
                break;
            }
        }
    }
    let allowance = if mode == "no-guards" { 0 } else { (*choice_budget).min(4096) };
    let mut choices = choices::Choices { remaining: allowance, explain };
    // A straight-line successor consumes its input immediately.
    let mut following = None;
    let mut remove = vec![];
    let mut decisions = Vec::new();
    for b in f.layout.blocks() {
        let mut facts = following.take().or_else(|| {
            let Some(parent) = graph[b].parent else {
                return graph[b].snapshot.take().map(|x| *x);
            };
            let info = &mut graph[parent];
            info.users -= 1;
            // Layout order can place a join before its dominator.
            if !info.has_output {
                return None;
            }
            if info.users == 0 {
                info.snapshot.take().map(|x| *x)
            } else {
                info.snapshot.as_deref().cloned()
            }
        }).unwrap_or_default();
        facts.single_fact = mode == "no-combination";
        facts.directed = call_ranges;
        if Some(b) == f.layout.entry_block() {
            for &(v, low, high) in bounds {
                if matches!(dfg.value_def(v), ValueDef::Param(owner, _) if owner == b)
                    && dfg.value_type(v) == I64
                {
                    facts.interval(v, low, high);
                }
            }
        }
        for &param in dfg.block_params(b) {
            if mode == "no-forwarding" || facts.forms.len() >= 48 {
                break;
            }
            if dfg.value_type(param) == I64 {
                let value = flow.resolved(f, param);
                if value != param {
                    facts.remember(param, facts.form(f, value));
                }
            }
        }
        if !edges.is_empty() && graph[b].parent.is_some() {
            edges.publish(f, b, graph[b].incoming, &mut facts, explain);
        }
        if choices.remaining > 0 && let Some(parent) = graph[b].parent {
            choices.join(f, b, parent, &flow.domtree, &graph, &mut facts);
        }
        if *descending_budget > 0 && graph[b].parent.is_some() && facts.bounds.len() < 24
            && !matches!(mode, "no-induction" | "no-guards")
            && let Some((limit, cursor)) = descending_bound(f, flow, b, &graph, descending_budget)
            && let Some(bound) = facts.form(f, limit).minus(&facts.form(f, cursor))
        {
            if explain {
                eprintln!("{} {b} descending cursor {cursor} <= {limit}", f.name);
            }
            facts.bounds.push(bound);
        }
        for i in f.layout.block_insts(b) {
            let data = &dfg.insts[i];
            match data.opcode() {
                Op::UaddOverflow | Op::UsubOverflow | Op::Isub | Op::Iadd => {
                    facts.arithmetic(f, i, false)
                }
                Op::Load | Op::Uextend if lookup && choices.remaining > 0 && facts.bounds.len() <= 22 => {
                    choices.remaining -= 1;
                    if let Some((low, high)) = relations.interval(f, flow, i) {
                        facts.interval(dfg.first_result(i), low, high);
                        if explain { eprintln!("{} {i} shared table range {low}..={high}", f.name); }
                    } else if let Some((low, high)) = tables.lookup(f, &facts, i) {
                        facts.interval(dfg.first_result(i), low, high);
                        if explain { eprintln!("{} {i} immutable table range {low}..={high}", f.name); }
                    }
                }
                Op::UmulOverflow if call_ranges => facts.product(f, i),
                Op::Ctz if mode != "no-masks" => facts.trailing(f, i, flow),
                Op::Umin | Op::Umax | Op::Select if choices.remaining > 0 => {
                    choices.value(f, i, &mut facts);
                }
                Op::Trapnz => {
                    let flag = dfg.resolve_aliases(dfg.inst_args(i)[0]);
                    let needed = facts.condition(f, flag, false);
                    if facts.safe.contains(&flag)
                        || !lookups.is_empty() && lookups.iter().any(|l| l.trap == i && l.safe(f, &facts, flag))
                        || needed.as_ref().is_some_and(|g| facts.proves_range(f, g))
                        || needed.is_none() && facts.equal(f, flag)
                        || choices.remaining > 0 && choices.combined_clear(f, flag, &facts)
                    {
                        if explain {
                            eprintln!("{} {i} eliminated by range facts for {flag}", f.name);
                        }
                        remove.push(i);
                    } else {
                        if explain {
                            match &needed {
                                Some(goal) => {
                                    eprintln!(
                                        "{} {i} locally unresolved, need nonnegative {goal:?}",
                                        f.name
                                    )
                                }
                                None => {
                                    if let ValueDef::Result(op, 1) = dfg.value_def(flag)
                                        && matches!(
                                            dfg.insts[op].opcode(),
                                            Op::UaddOverflow | Op::UsubOverflow
                                        )
                                    {
                                        let args = dfg.inst_args(op);
                                        let a = args[0];
                                        let b = args[1];
                                        if dfg.insts[op].opcode() == Op::UsubOverflow {
                                            eprintln!(
                                                "{} {i} locally unresolved, need {b} <= {a}",
                                                f.name
                                            );
                                        } else {
                                            eprintln!(
                                                "{} {i} locally unresolved, need {a} + {b} <= max unsigned {}",
                                                f.name,
                                                dfg.value_type(a)
                                            );
                                        }
                                    } else {
                                        eprintln!(
                                            "{} {i} locally unresolved, no range certificate for {flag}",
                                            f.name
                                        );
                                    }
                                }
                            }
                        }
                        if mode == "no-continuation" {
                            continue;
                        }
                        // A checked add/sub result agrees with mathematical
                        // arithmetic on the continuation of its flag check.
                        if let ValueDef::Result(op, 1) = dfg.value_def(flag)
                            && matches!(dfg.insts[op].opcode(), Op::UaddOverflow | Op::UsubOverflow)
                        {
                            facts.arithmetic(f, op, true);
                        }
                        // The remainder of this block is reached only on success.
                        if facts.bounds.len() < 24 {
                            if let Some(bound) = needed {
                                facts.bounds.push(bound);
                            } else if call_ranges {
                                facts.assume(f, flag, false);
                            }
                        }
                    }
                }
                Op::Brif | Op::Jump => {
                    // A proved unsigned comparison can select the implementation
                    // even if both operands are dynamic. Keep the original CFG for
                    // the remaining clients of Flow. Simplification folds the flag.
                    if mode != "no-guards" && mode != "no-dispatch"
                        && choices.remaining > 0 && !facts.bounds.is_empty()
                        && let Data::Brif { arg, .. } = *data
                        && Facts::comparison(f, arg).is_some()
                    {
                        choices.remaining -= 1;
                        for truth in [true, false] {
                            if facts.condition(f, arg, truth).is_some_and(|g| facts.proves_range(f, &g)) {
                                decisions.push((i, dfg.value_type(arg), truth));
                                break;
                            }
                        }
                    }
                    let outgoing = data.branch_destination(&dfg.jump_tables, &dfg.exception_tables);
                    for (index, call) in outgoing.iter().enumerate() {
                        let target = call.block(&dfg.value_lists);
                        if let Some((_, limit, cursor, proved)) = candidates.get_mut(&target) {
                            let given = |input| {
                                let value = match input {
                                    Input::Column(index) => call.args(&dfg.value_lists).nth(index)?.as_value()?,
                                    Input::Fixed(value) => value,
                                };
                                Some(facts.form(f, value))
                            };
                            if flow.domtree.is_reachable(b)
                                && let (Some(end), Some(at)) = (given(*limit), given(*cursor))
                                && end.minus(&at).is_some_and(|g| facts.proves(&g))
                            {
                                *proved += 1;
                            }
                        }
                        if !edges.is_empty() && graph[target].incoming > 1 && flow.domtree.is_reachable(b) {
                            let branch = match *data {
                                Data::Brif { arg, .. } => Some((arg, index == 0)),
                                _ => None,
                            };
                            edges.prove(f, call, branch, &mut facts, join_budget);
                        }
                        // Never overwrite the output of an earlier block
                        // with input from a later predecessor.
                        if graph[target].incoming != 1 || graph[target].backward
                            || Some(target) == f.layout.entry_block()
                        {
                            continue;
                        }
                        // Transfer the snapshot to its last consumer when
                        // no merge needs to inherit from this dominator.
                        let mut next = if index + 1 == outgoing.len() && graph[b].users == 0 {
                            std::mem::take(&mut facts)
                        } else {
                            facts.clone()
                        };
                        if mode != "no-guards"
                            && let Data::Brif { arg, .. } = *data
                        {
                            next.assume(f, arg, index == 0);
                        }
                        if Some(target) == f.layout.next_block(b) {
                            following = Some(next);
                        } else {
                            graph[target].snapshot = Some(Box::new(next));
                        }
                    }
                }
                _ => {}
            }
        }
        if graph[b].users > 0 {
            graph[b].snapshot = Some(Box::new(facts));
            graph[b].has_output = true;
        }
    }
    *choice_budget -= allowance - choices.remaining;
    for (b, (trap, _, _, count)) in candidates {
        if count == graph[b].incoming && !remove.contains(&trap) {
            if explain {
                eprintln!("{} {trap} eliminated by induction on {count} edges", f.name);
            }
            remove.push(trap);
        }
    }
    for (inst, ty, truth) in decisions {
        use cranelift_codegen::{cursor::{Cursor, FuncCursor}, ir::InstBuilder};
        let mut pos = FuncCursor::new(f);
        pos.goto_inst(inst);
        let constant = pos.ins().iconst(ty, i64::from(truth));
        if let Data::Brif { arg, .. } = &mut f.dfg.insts[inst] { *arg = constant; }
        if explain { eprintln!("{} {inst} proved branch {truth}", f.name); }
    }
    for i in remove {
        f.layout.remove_inst(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use IntCC::*;
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, TrapCode},
    };

    #[test]
    fn a_proved_lower_bound_decides_only_the_matching_dispatch() {
        for (limit, expected) in [(63, Some(false)), (64, Some(false)), (65, None)] {
            let mut f = Function::new();
            let [entry, wide, small] = [(); 3].map(|_| f.dfg.make_block());
            for b in [entry, wide, small] { f.layout.append_block(b); }
            let n = f.dfg.append_block_param(entry, I64);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(entry);
            let k = pos.ins().iconst(I64, limit);
            let flag = pos.ins().icmp(UnsignedLessThan, n, k);
            let branch = pos.ins().brif(flag, small, &[], wide, &[]);
            for b in [small, wide] {
                pos.goto_bottom(b);
                pos.ins().return_(&[]);
            }
            let flow = super::super::alias::Flow::new(&f);
            eliminate_with(&mut f, &flow, "", &mut 256, &mut 256, &[(n, 64, u64::MAX)], true);
            let Data::Brif { arg, .. } = f.dfg.insts[branch] else { panic!() };
            if let Some(answer) = expected {
                let ValueDef::Result(inst, _) = f.dfg.value_def(arg) else { panic!() };
                assert!(matches!(f.dfg.insts[inst], Data::UnaryImm { opcode: Op::Iconst, imm } if imm.bits() == i64::from(answer)));
            } else { assert_eq!(arg, flag); }
        }
    }

    #[test]
    fn intrinsic_bounds_stop_at_the_actual_unsigned_maximum() {
        use cranelift_codegen::ir::types::I8;
        let mut f = Function::new();
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        let byte = f.dfg.append_block_param(b, I8);
        let x = f.dfg.append_block_param(b, I64);
        let mut pos = FuncCursor::new(&mut f);
        pos.goto_bottom(b);
        let six = pos.ins().iconst(I64, 6);
        let shift = pos.ins().iconst(I64, 56);
        let full = pos.ins().iconst(I64, 64);
        let low = pos.ins().uextend(I64, byte);
        let high = pos.ins().ushr(x, shift);
        let bit = pos.ins().icmp(IntCC::Equal, x, six);
        let odd = pos.ins().iconst(I64, 3);
        let zero = pos.ins().iconst(I64, 0);
        let facts = Facts { directed: true, ..Default::default() };
        let cases = [
            (low, 255),
            (high, 255),
            (pos.ins().uextend(I64, bit), 1),
            (pos.ins().umul_overflow(x, six).0, MAX - 1),
            (pos.ins().imul(full, x), MAX - 63),
            (pos.ins().imul(x, odd), MAX),
            (pos.ins().imul(x, zero), 0),
            (pos.ins().ishl(x, six), MAX - 63),
            (pos.ins().ishl(x, full), MAX),
            (pos.ins().ishl(x, x), MAX),
            (pos.ins().band(six, x), 6),
            (pos.ins().umin(x, six), 6),
            (pos.ins().urem(x, six), 5),
            (pos.ins().sextend(I64, byte), MAX),
            (pos.ins().ushr(x, full), MAX),
            (pos.ins().ushr(x, x), MAX),
            (pos.ins().bor(six, x), MAX),
        ];
        for (value, max) in cases {
            let goal = |offset| Form { offset, terms: smallvec![(value, -1)] };
            assert!(facts.proves_range(&f, &goal(max)));
            assert!(!facts.proves_range(&f, &goal(max - 1)));
        }
        let sum = Form { offset: 510, terms: smallvec![(low, -1), (high, -1)] };
        assert!(facts.proves_range(&f, &sum));
        assert!(!Facts::default().proves_range(&f, &sum));
        assert!(!facts.proves_range(&f, &Form { offset: 509, ..sum }));
    }

    #[test]
    fn independent_lower_bounds_do_not_exhaust_a_short_range_proof() {
        let mut f = Function::new();
        let b = f.dfg.make_block();
        f.layout.append_block(b);
        let [n, i, j] = [(); 3].map(|_| f.dfg.append_block_param(b, I64));
        let mut facts = Facts { directed: true, ..Default::default() };
        facts.interval(n, 4, 17);
        facts.bounds.push(Form { offset: -1, terms: smallvec![(n, 1), (i, -1)] });
        for k in 1..=9 {
            facts.interval(f.dfg.append_block_param(b, I64), k, k + 100);
        }
        let at_most = |v, hi| Form { offset: hi, terms: smallvec![(v, -1)] };
        assert!(facts.proves(&Form { offset: -4, terms: smallvec![(n, 1)] }));
        assert!(facts.proves(&at_most(i, 16)));
        assert!(!facts.proves(&at_most(i, 15)));
        assert!(!facts.proves(&at_most(j, 16)));
        facts.single_fact = true;
        assert!(!facts.proves(&at_most(i, 16)));
    }

    #[test]
    fn choice_order_needs_the_actual_operands_and_both_arms() {
        for (cc, flip, other, bypass, lower, safe) in [
            (UnsignedLessThan, false, false, false, true, true),
            (UnsignedLessThanOrEqual, true, false, false, false, true),
            (UnsignedGreaterThan, false, false, false, false, true),
            (UnsignedGreaterThanOrEqual, true, false, false, true, true),
            (UnsignedLessThan, false, false, false, false, false),
            (SignedLessThan, false, false, false, true, false),
            (UnsignedLessThan, false, true, false, true, false),
            (UnsignedLessThan, false, false, true, true, false),
        ] {
            let mut f = Function::new();
            let [entry, compare, yes, no, join] = [(); 5].map(|_| f.dfg.make_block());
            for b in [entry, compare, yes, no, join] {
                f.layout.append_block(b);
            }
            let [x, y, z] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
            let chosen = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(entry);
            if bypass {
                pos.ins().brif(z, compare, &[], yes, &[]);
            } else {
                pos.ins().jump(compare, &[]);
            }
            pos.goto_bottom(compare);
            let test = pos.ins().icmp(cc, x, y);
            pos.ins().brif(test, yes, &[], no, &[]);
            let (a, b) = if flip { (y, x) } else { (x, y) };
            pos.goto_bottom(yes);
            pos.ins().jump(join, &[a.into()]);
            pos.goto_bottom(no);
            let b = if other { z } else { b };
            pos.ins().jump(join, &[b.into()]);
            pos.goto_bottom(join);
            let fail = if lower { UnsignedGreaterThan } else { UnsignedLessThan };
            let [left, right] = [x, y].map(|v| pos.ins().icmp(fail, chosen, v));
            let either = pos.ins().bor(left, right);
            let trap = pos.ins().trapnz(either, TrapCode::unwrap_user(1));
            pos.ins().return_(&[]);
            eliminate(&mut f);
            assert_eq!(f.layout.inst_block(trap).is_none(), safe, "{cc:?} {flip} {other} {bypass} {lower}");
        }
    }

    #[test]
    fn dynamic_mask_and_remainder_use_the_exact_bound() {
        for case in ["modulo", "mask", "reversed", "or", "wrapped", "unrelated", "strict"] {
            let mut f = Function::new();
            let entry = f.dfg.make_block();
            f.layout.append_block(entry);
            let [key, n, other] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let one = pos.ins().iconst(I64, 1);
            let (mask, overflow) = pos.ins().usub_overflow(n, one);
            let guard = (case != "wrapped").then(|| pos.ins().trapnz(overflow, TrapCode::unwrap_user(1)));
            let index = match case {
                "modulo" | "unrelated" | "strict" => pos.ins().urem(key, n),
                "or" => pos.ins().bor(key, mask),
                "reversed" => pos.ins().band(mask, key),
                _ => pos.ins().band(key, mask),
            };
            let limit = match case { "strict" => mask, "unrelated" => other, _ => n };
            let bad = pos.ins().icmp(UnsignedGreaterThanOrEqual, index, limit);
            let check = pos.ins().trapnz(bad, TrapCode::unwrap_user(1));
            pos.ins().return_(&[]);
            let flow = super::super::alias::Flow::new(&f);
            eliminate_with(&mut f, &flow, "", &mut 65536, &mut 65536, &[], true);
            if let Some(guard) = guard {
                assert!(f.layout.inst_block(guard).is_some(), "{case}");
            }
            assert_eq!(f.layout.inst_block(check).is_none(),
                matches!(case, "modulo" | "mask" | "reversed"), "{case}");
        }
    }

    #[test]
    fn a_reduced_index_needs_the_same_bound_on_every_incoming_edge() {
        for case in [
            "direct", "forward", "reverse", "other-mask", "wrap", "other-divisor", "signed",
            "shorter", "bypass", "loop", "disabled", "no-budget", "no-joins",
        ] {
            let mut f = Function::new();
            let [entry, fork, left, right, join] = [(); 5].map(|_| f.dfg.make_block());
            let via = (case == "forward").then(|| f.dfg.make_block());
            for b in [entry, fork, left, right, join].into_iter().chain(via) {
                f.layout.append_block(b);
            }
            let [key, n, other] = [(); 3].map(|_| f.dfg.append_block_param(entry, I64));
            let index = f.dfg.append_block_param(join, I64);
            let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
            let one = pos.ins().iconst(I64, 1);
            let (mask, overflow) = pos.ins().usub_overflow(n, one);
            let guard = (case != "wrap").then(|| pos.ins().trapnz(overflow, TrapCode::unwrap_user(1)));
            match case {
                "bypass" => pos.ins().brif(other, fork, &[], join, &[key.into()]),
                "loop" => pos.ins().jump(join, &[key.into()]),
                _ => pos.ins().jump(fork, &[]),
            };
            pos.goto_bottom(fork);
            let first = via.unwrap_or(right);
            let (yes, no) = if case == "reverse" { (first, left) } else { (left, first) };
            pos.ins().brif(key, yes, &[], no, &[]);
            if let Some(via) = via {
                pos.goto_bottom(via);
                pos.ins().jump(right, &[]);
            }
            pos.goto_bottom(left);
            let masked = pos.ins().band(key, if case == "other-mask" { other } else { mask });
            pos.ins().jump(join, &[masked.into()]);
            pos.goto_bottom(right);
            let rest = match case {
                "signed" => pos.ins().srem(key, n),
                "other-divisor" => pos.ins().urem(key, other),
                _ => pos.ins().urem(key, n),
            };
            pos.ins().jump(join, &[rest.into()]);
            pos.goto_bottom(join);
            let limit = if case == "shorter" { mask } else { n };
            let bad = pos.ins().icmp(UnsignedGreaterThanOrEqual, index, limit);
            let check = pos.ins().trapnz(bad, TrapCode::unwrap_user(2));
            if case == "loop" {
                pos.ins().jump(fork, &[]);
            } else {
                pos.ins().return_(&[]);
            }
            let flow = super::super::alias::Flow::new(&f);
            let mut budget = if case == "no-budget" { 0 } else { 256 };
            let mode = if case == "no-joins" { case } else { "" };
            eliminate_with(&mut f, &flow, mode, &mut 0, &mut budget, &[], case != "disabled");
            if let Some(guard) = guard {
                assert!(f.layout.inst_block(guard).is_some(), "{case}");
            }
            assert_eq!(f.layout.inst_block(check).is_none(),
                matches!(case, "direct" | "forward" | "reverse"), "{case}");
        }
    }

    #[test]
    fn unsigned_select_and_extrema_prove_only_the_matching_inequalities() {
        let mut f = Function::new();
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        let [a, b, c] = [(); 3].map(|_| f.dfg.append_block_param(block, I64));
        let mut pos = FuncCursor::new(&mut f);
        pos.goto_bottom(block);
        let lt = pos.ins().icmp(UnsignedLessThan, a, b);
        let select = pos.ins().select(lt, b, a);
        let min = pos.ins().umin(a, b);
        let max = pos.ins().umax(a, b);
        let mut traps = vec![];
        for (value, bad) in [(min, UnsignedGreaterThan), (max, UnsignedLessThan), (select, UnsignedLessThan)] {
            let [x, y] = [a, b].map(|v| pos.ins().icmp(bad, value, v));
            let either = pos.ins().bor(x, y);
            traps.push(pos.ins().trapnz(either, TrapCode::unwrap_user(1)));
        }
        let [x, y] = [a, c].map(|v| pos.ins().icmp(UnsignedGreaterThan, min, v));
        let either = pos.ins().bor(x, y);
        let keep = pos.ins().trapnz(either, TrapCode::unwrap_user(1));
        pos.ins().return_(&[]);
        eliminate(&mut f);
        assert!(traps.into_iter().all(|trap| f.layout.inst_block(trap).is_none()));
        assert!(f.layout.inst_block(keep).is_some());
    }

    // The first trap establishes a bound on its continuation. Compare every
    // removed trap with an unsigned oracle at both ends of the interval.
    #[test]
    fn checked_offsets_keep_the_first_failure_and_all_stronger_guards() {
        for add in [false, true] {
            for stride in [1u64, 64, u64::MAX / 2, u64::MAX - 1] {
                for delta in [stride - 1, stride, stride + 1] {
                    let mut f = Function::new();
                    let entry = f.dfg.make_block();
                    f.layout.append_block(entry);
                    let base = f.dfg.append_block_param(entry, I64);
                    let other = f.dfg.append_block_param(entry, I64);
                    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
                    let mut guard = |v, offset: u64| {
                        let n = pos.ins().iconst(I64, offset as i64);
                        let (_, flag) = if add { pos.ins().uadd_overflow(v, n) }
                            else { pos.ins().usub_overflow(v, n) };
                        pos.ins().trapnz(flag, TrapCode::unwrap_user(1))
                    };
                    let first = guard(base, stride);
                    let next = guard(base, delta);
                    let unrelated = guard(other, stride);
                    pos.ins().return_(&[]);
                    let mut disabled = f.clone();
                    let flow = super::super::alias::Flow::new(&disabled);
                    eliminate_with(
                        &mut disabled,
                        &flow,
                        "no-continuation",
                        &mut 65536,
                        &mut 65536,
                        &[],
                        false,
                    );
                    assert_eq!(disabled.layout.inst_block(next).is_some(), delta > 0);
                    eliminate(&mut f);
                    assert!(f.layout.inst_block(first).is_some());
                    assert!(f.layout.inst_block(unrelated).is_some());
                    let last = if add { u64::MAX - stride } else { stride };
                    let fails = if add { last.checked_add(delta) } else { last.checked_sub(delta) }.is_none();
                    assert_eq!(f.layout.inst_block(next).is_some(), fails, "{add} {stride} {delta}");
                }
            }
        }
    }

    #[test]
    fn a_bypassed_check_establishes_no_bound_at_a_join() {
        let mut f = Function::new();
        let [entry, checked, join] = [(); 3].map(|_| f.dfg.make_block());
        for b in [entry, checked, join] { f.layout.append_block(b); }
        let base = f.dfg.append_block_param(entry, I64);
        let cond = f.dfg.append_block_param(entry, cranelift_codegen::ir::types::I8);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        pos.ins().brif(cond, checked, &[], join, &[]);
        pos.goto_bottom(checked);
        let large = pos.ins().iconst(I64, 64);
        let (_, flag) = pos.ins().uadd_overflow(base, large);
        let first = pos.ins().trapnz(flag, TrapCode::unwrap_user(1));
        pos.ins().jump(join, &[]);
        pos.goto_bottom(join);
        let small = pos.ins().iconst(I64, 32);
        let (_, flag) = pos.ins().uadd_overflow(base, small);
        let second = pos.ins().trapnz(flag, TrapCode::unwrap_user(2));
        pos.ins().return_(&[]);
        eliminate(&mut f);
        assert!(f.layout.inst_block(first).is_some());
        assert!(f.layout.inst_block(second).is_some());
    }

    #[test]
    fn conjunction_requires_an_empty_intersection() {
        for (cap, strict, removed) in [(64, true, true), (64, false, false), (65, true, false)] {
            let mut f = Function::new();
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let [index, end, peer] = [(); 3].map(|_| f.dfg.append_block_param(b, I64));
            let mut pos = FuncCursor::new(&mut f).at_bottom(b);
            let bound = pos.ins().iconst(I64, cap);
            let width = pos.ins().iconst(I64, 64);
            let over = pos.ins().icmp(UnsignedGreaterThan, end, bound);
            let first = pos.ins().trapnz(over, TrapCode::unwrap_user(1));
            let cond = if strict { UnsignedLessThan } else { UnsignedLessThanOrEqual };
            let active = pos.ins().icmp(cond, index, end);
            let [guard, unrelated] = [index, peer].map(|word| {
                let past = pos.ins().icmp(UnsignedGreaterThanOrEqual, word, width);
                let both = pos.ins().band(past, active);
                pos.ins().trapnz(both, TrapCode::unwrap_user(2))
            });
            pos.ins().return_(&[]);
            let flow = super::super::alias::Flow::new(&f);
            eliminate_with(&mut f, &flow, "", &mut 0, &mut 256, &[], true);
            assert!(f.layout.inst_block(first).is_some());
            assert_eq!(f.layout.inst_block(guard).is_none(), removed);
            assert!(f.layout.inst_block(unrelated).is_some());
        }
    }

    #[test]
    fn lower_bounds_transfer_only_in_the_implied_direction() {
        let mut f = Function::new();
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        let [a, b] = [(); 2].map(|_| f.dfg.append_block_param(block, I64));
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let four = pos.ins().iconst(I64, 4);
        let lower = pos.ins().icmp(UnsignedGreaterThanOrEqual, a, four);
        let order = pos.ins().icmp(UnsignedGreaterThanOrEqual, b, a);
        let target = pos.ins().icmp(UnsignedGreaterThanOrEqual, b, four);
        for (known, direction, proved) in [(false, true, false), (true, false, false), (true, true, true)] {
            let mut facts = Facts { directed: true, ..Default::default() };
            if known {
                facts.assume(&f, lower, true);
            }
            facts.assume(&f, order, direction);
            assert_eq!(facts.proves(&facts.condition(&f, target, true).unwrap()), proved);
        }
    }

    #[test]
    fn equal_extents_transfer_only_on_the_dominating_edge() {
        for (relation, truth) in [(Equal, true), (NotEqual, false), (NotEqual, true), (Equal, false)] {
            for reverse in [false, true] {
                let mut f = Function::new();
                let [entry, check, body, done] = [(); 4].map(|_| f.dfg.make_block());
                for b in [entry, check, body, done] {
                    f.layout.append_block(b);
                }
                let [left, right, next, index] = [(); 4].map(|_| f.dfg.append_block_param(entry, I64));
                let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
                let cmp = pos.ins().icmp(relation, left, right);
                let cmp = pos.ins().uextend(I64, cmp);
                let (yes, no) = if truth { (check, done) } else { (done, check) };
                pos.ins().brif(cmp, yes, &[], no, &[]);
                pos.goto_bottom(check);
                let (a, b) = if reverse { (right, left) } else { (left, right) };
                let inside = pos.ins().icmp(UnsignedLessThan, index, a);
                pos.ins().brif(inside, body, &[], done, &[]);
                pos.goto_bottom(body);
                let different = pos.ins().icmp(NotEqual, a, b);
                let same = pos.ins().trapnz(different, TrapCode::unwrap_user(2));
                let [peer, unrelated] = [b, next].map(|bound| {
                    let flag = pos.ins().icmp(UnsignedGreaterThanOrEqual, index, bound);
                    pos.ins().trapnz(flag, TrapCode::unwrap_user(1))
                });
                pos.ins().jump(done, &[]);
                pos.goto_bottom(done);
                let different = pos.ins().icmp(NotEqual, a, b);
                let after_join = pos.ins().trapnz(different, TrapCode::unwrap_user(2));
                pos.ins().return_(&[]);
                let flow = super::super::alias::Flow::new(&f);
                eliminate_with(&mut f, &flow, "", &mut 0, &mut 0, &[], true);
                assert_eq!(f.layout.inst_block(same).is_none(), (relation == Equal) == truth);
                // If the entering edge lacked the fact, the first check
                // itself now establishes equality on the continuation.
                assert!(f.layout.inst_block(peer).is_none());
                assert!(f.layout.inst_block(unrelated).is_some());
                assert!(f.layout.inst_block(after_join).is_some());
            }
        }
    }

    // Test both branch directions, strict boundaries and unrelated operands
    // against concrete unsigned values including the machine limits.
    #[test]
    fn guards_imply_only_valid_trap_removals() {
        let comparisons = [
            UnsignedLessThan,
            UnsignedLessThanOrEqual,
            UnsignedGreaterThan,
            UnsignedGreaterThanOrEqual,
        ];
        let holds = |cc, a: u64, b: u64| match cc {
            UnsignedLessThan => a < b,
            UnsignedLessThanOrEqual => a <= b,
            UnsignedGreaterThan => a > b,
            UnsignedGreaterThanOrEqual => a >= b,
            _ => unreachable!(),
        };
        for guard in comparisons {
            for trap in comparisons {
                for truth in [true, false] {
                    let mut f = Function::new();
                    let [start, body, done] = [(); 3].map(|_| f.dfg.make_block());
                    for b in [start, body, done] {
                        f.layout.append_block(b);
                    }
                    let [a, b, c] = [(); 3].map(|_| f.dfg.append_block_param(start, I64));
                    let mut pos = FuncCursor::new(&mut f);
                    pos.goto_bottom(start);
                    let check = pos.ins().icmp(guard, a, b);
                    let (yes, no) = if truth { (body, done) } else { (done, body) };
                    pos.ins().brif(check, yes, &[], no, &[]);
                    pos.goto_bottom(body);
                    let mut traps = vec![];
                    for other in [b, c] {
                        let cond = pos.ins().icmp(trap, a, other);
                        traps.push(pos.ins().trapnz(cond, TrapCode::unwrap_user(1)));
                    }
                    pos.ins().jump(done, &[]);
                    pos.goto_bottom(done);
                    pos.ins().return_(&[]);
                    eliminate(&mut f);
                    assert!(f.layout.inst_block(traps[1]).is_some());
                    let samples = [0, 1, 2, u64::MAX - 1, u64::MAX];
                    let possible = samples.iter().any(|&x| {
                        samples
                            .iter()
                            .any(|&y| holds(guard, x, y) == truth && holds(trap, x, y))
                    });
                    assert_eq!(
                        f.layout.inst_block(traps[0]).is_some(),
                        possible,
                        "{guard:?} {truth} {trap:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_a_nonzero_narrow_mask_has_a_lane_below_sixteen() {
        for nonzero in [false, true] {
            let mut f = Function::new();
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            let bits = f
                .dfg
                .append_block_param(block, cranelift_codegen::ir::types::I16);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(block);
            let mask = pos.ins().uextend(I64, bits);
            let zero = pos.ins().iconst(I64, 0);
            if nonzero {
                let empty = pos.ins().icmp(Equal, mask, zero);
                pos.ins().trapnz(empty, TrapCode::unwrap_user(1));
            }
            let lane = pos.ins().ctz(mask);
            let width = pos.ins().iconst(I64, 16);
            let outside = pos.ins().icmp(UnsignedGreaterThanOrEqual, lane, width);
            let trap = pos.ins().trapnz(outside, TrapCode::unwrap_user(1));
            pos.ins().return_(&[]);
            eliminate(&mut f);
            assert_eq!(f.layout.inst_block(trap).is_none(), nonzero);
        }
    }

    #[test]
    fn combined_masks_bound_only_their_actual_width() {
        for (shift, limit, safe) in [
            (16, 32, true),
            (17, 32, false),
            (16, 31, false),
            (48, 32, false),
        ] {
            let mut f = Function::new();
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            let low = f
                .dfg
                .append_block_param(block, cranelift_codegen::ir::types::I16);
            let high = f
                .dfg
                .append_block_param(block, cranelift_codegen::ir::types::I16);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(block);
            let low = pos.ins().uextend(I64, low);
            let high = pos.ins().uextend(I64, high);
            let amount = pos.ins().iconst(I64, shift);
            let shifted = pos.ins().ishl(high, amount);
            let mask = pos.ins().bor(low, shifted);
            let zero = pos.ins().iconst(I64, 0);
            let empty = pos.ins().icmp(Equal, mask, zero);
            pos.ins().trapnz(empty, TrapCode::unwrap_user(1));
            let lane = pos.ins().ctz(mask);
            let width = pos.ins().iconst(I64, limit);
            let outside = pos.ins().icmp(UnsignedGreaterThanOrEqual, lane, width);
            let trap = pos.ins().trapnz(outside, TrapCode::unwrap_user(1));
            pos.ins().return_(&[]);
            eliminate(&mut f);
            assert_eq!(f.layout.inst_block(trap).is_none(), safe);
        }
    }

    #[test]
    fn descending_bound_requires_guarded_latches_and_one_stable_seed() {
        // Check both the low index and the decremented high index. An
        // unchecked wrap, a bypass or a different seed invalidates both.
        for (guard, stride, other_seed, bypass, safe) in [
            (UnsignedLessThan, 1, false, false, true),
            (UnsignedGreaterThanOrEqual, 1, false, false, true),
            (UnsignedLessThanOrEqual, 1, false, false, false),
            (UnsignedLessThan, 2, false, false, false),
            (UnsignedLessThan, 1, true, false, false),
            (UnsignedLessThan, 1, false, true, false),
            (UnsignedLessThan, 0, false, false, false),
        ] {
            let mut f = Function::new();
            let [entry, head, body, latch, exit] = [(); 5].map(|_| f.dfg.make_block());
            for b in [entry, head, body, latch, exit] {
                f.layout.append_block(b);
            }
            let len = f.dfg.append_block_param(entry, I64);
            let low = f.dfg.append_block_param(entry, I64);
            let step = f.dfg.append_block_param(entry, I64);
            let high = f.dfg.append_block_param(head, I64);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(entry);
            let seed = if other_seed { step } else { len };
            pos.ins().brif(step, head, &[len.into()], head, &[seed.into()]);
            pos.goto_bottom(head);
            let test = pos.ins().icmp(guard, low, high);
            let other = if bypass { latch } else { exit };
            let (yes, no) = if guard == UnsignedGreaterThanOrEqual { (other, body) } else { (body, other) };
            pos.ins().brif(test, yes, &[], no, &[]);
            pos.goto_bottom(body);
            let past = pos.ins().icmp(UnsignedGreaterThanOrEqual, low, len);
            let first = pos.ins().trapnz(past, TrapCode::unwrap_user(1));
            pos.ins().jump(latch, &[]);
            pos.goto_bottom(latch);
            let delta = if stride == 0 { step } else { pos.ins().iconst(I64, stride) };
            let next = pos.ins().isub(high, delta);
            let past = pos.ins().icmp(UnsignedGreaterThanOrEqual, next, len);
            let second = pos.ins().trapnz(past, TrapCode::unwrap_user(1));
            pos.ins().jump(head, &[next.into()]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[]);
            let flow = super::super::alias::Flow::new(&f);
            eliminate_with(&mut f, &flow, "", &mut 0, &mut 0, &[], false);
            assert!(f.layout.inst_block(first).is_some() && f.layout.inst_block(second).is_some());
            eliminate(&mut f);
            for trap in [first, second] {
                assert_eq!(f.layout.inst_block(trap).is_none(), safe,
                    "{guard:?} {stride} other={other_seed} bypass={bypass} {trap}");
            }
        }
    }

    #[test]
    fn induction_requires_entry_and_every_back_edge() {
        for (initial, stride, safe, fixed) in [false, true].into_iter().flat_map(|fixed| {
            [(0, 16, true, fixed), (0, 17, false, fixed), (1, 16, false, fixed)]
        }) {
            let mut f = Function::new();
            let [entry, head, body, exit] = [(); 4].map(|_| f.dfg.make_block());
            for b in [entry, head, body, exit] {
                f.layout.append_block(b);
            }
            let len = f.dfg.append_block_param(entry, I64);
            let limit = if fixed { len } else { f.dfg.append_block_param(head, I64) };
            let cursor = f.dfg.append_block_param(head, I64);
            let mut pos = FuncCursor::new(&mut f);
            pos.goto_bottom(entry);
            let start = pos.ins().iconst(I64, initial);
            let args = [len.into(), start.into()];
            pos.ins().jump(head, &args[usize::from(fixed)..]);
            pos.goto_bottom(head);
            let (left, underflow) = pos.ins().usub_overflow(limit, cursor);
            let trap = pos.ins().trapnz(underflow, TrapCode::unwrap_user(1));
            let width = pos.ins().iconst(I64, 16);
            let fits = pos.ins().icmp(UnsignedGreaterThanOrEqual, left, width);
            pos.ins().brif(fits, body, &[], exit, &[]);
            pos.goto_bottom(body);
            let step = pos.ins().iconst(I64, stride);
            let (next, overflow) = pos.ins().uadd_overflow(cursor, step);
            pos.ins().trapnz(overflow, TrapCode::unwrap_user(1));
            let args = [limit.into(), next.into()];
            pos.ins().jump(head, &args[usize::from(fixed)..]);
            pos.goto_bottom(exit);
            pos.ins().return_(&[]);
            eliminate(&mut f);
            assert_eq!(
                f.layout.inst_block(trap).is_none(),
                safe,
                "{initial} {stride} fixed={fixed}"
            );
        }
    }
}
