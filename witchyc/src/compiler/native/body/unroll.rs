//! Strip-mine a canonical ascending U64 loop at the original source sites.
//! Each duplicate uses the original scalar lowering, including traps.
//! The fast loop precedes the unchanged scalar loop, which covers the tail.
use super::{Binary, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, Result, Stmt, Ty, Value};

mod split;

#[derive(Default)]
pub(in crate::compiler::native) struct State {
    pub scan: bool,
    pub folds: usize,
    pub fold_growth: usize,
    pub fold_visits: usize,
    pub fold_budget: usize,
    pub fold_ns: u128,
    pub widen: bool,
    pub lanes: bool,
    pub lane_counts: usize,
    pub maps: bool,
    pub mapped: usize,
    pub guarded_maps: usize,
    pub map_limits: usize,
    pub fold: bool,
    pub rangescan: bool,
    pub stream: bool,
    pub ranged: usize,
    pub streams: usize,
    pub stream_extra: usize,
    pub short_slices: u64,
    pub fold_short: usize,
    pub conditions: bool,
    pub unswitch: bool,
    pub peel: bool,
    pub reductions: bool,
    pub split: usize,
    pub split_visits: usize,
    pub split_growth: usize,
    pub split_ns: u128,
    pub split_refused: usize,
    pub considered: usize,
    pub unswitched: usize,
    pub peeled: usize,
    pub unswitch_growth: usize,
    pub unswitch_ns: u128,
    pub refused: usize,
    pub scans: usize,
    pub scan_visits: usize,
    pub scan_ns: u128,
    pub factor: Option<usize>,
    pub available: usize,
    pub visit_limit: usize,
    pub measure: bool,
    pub ns: u128,
    pub visits: usize,
    pub growth: usize,
    pub full: usize,
    pub partial: usize,
    pub declined: usize,
    pub exhausted: bool,
}

#[derive(Debug, PartialEq)]
enum Shape {
    Full(usize),
    Chunk(usize),
}

fn choose(trip: Option<u64>, cost: usize, locals: u32, factor: Option<usize>) -> Option<Shape> {
    if factor == Some(1) || cost == 0 {
        return None;
    }
    if let Some(n) = trip
        && n <= 8
        && n as usize * cost <= 96
        && factor.is_none()
    {
        return Some(Shape::Full(n as usize));
    }
    let width = match factor {
        Some(k @ (2 | 4)) => k,
        None if locals <= 5 && cost <= 10 => 4,
        None if locals <= 9 && cost <= 28 => 2,
        _ => return None,
    };
    if trip.is_some_and(|n| n < width as u64) {
        return None;
    }
    Some(Shape::Chunk(width))
}

fn variable(expr: &Expr) -> Option<u32> {
    match &expr.kind {
        Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() && p.ty == Ty::U64 => {
            Some(p.root)
        }
        _ => None,
    }
}

// A scalar local and a literal are the complete operands. The original
// logical site remains authoritative outside the guarded copies.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Operation {
    op: Binary,
    id: u32,
    constant: u64,
}

impl Operation {
    pub(super) fn of(e: &Expr) -> Option<Self> {
        let Logical::Binary(_, op, left, right) = &e.kind else {
            return None;
        };
        let Logical::U64(constant) = right.kind else {
            return None;
        };
        if e.ty != Ty::U64 || right.ty != Ty::U64 {
            return None;
        }
        Some(Self {
            op: *op,
            id: variable(left)?,
            constant,
        })
    }
}

#[derive(Default)]
pub(super) struct Reuse {
    pub invariant: Option<(Operation, Value)>,
    pub offset: Option<(Operation, Value)>,
}

struct Census {
    ids: [u32; 16],
    count: usize,
    cost: usize,
    bound_index: u32,
    offset: Option<Operation>,
    invariant: Option<Operation>,
}

impl Census {
    fn add(&mut self, id: u32) -> bool {
        if self.ids[..self.count].contains(&id) {
            return true;
        }
        if self.count == self.ids.len() {
            return false;
        }
        self.ids[self.count] = id;
        self.count += 1;
        true
    }
    fn operand(&mut self, e: &Expr) -> bool {
        if let Some(op) = Operation::of(e) {
            match op.op {
                Binary::Mul if op.id == self.bound_index && op.constant > 1 => {
                    self.offset = Some(op)
                }
                Binary::Div | Binary::Rem if op.id != self.bound_index && op.constant != 0 => {
                    self.invariant = Some(op)
                }
                _ => (),
            }
        }
        self.cost += 1;
        if self.cost > 40 || e.ty != Ty::U64 {
            return false;
        }
        match &e.kind {
            Logical::U64(_) => true,
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => self.add(p.root),
            Logical::Binary(
                _,
                Binary::Add | Binary::Sub | Binary::Mul | Binary::Div | Binary::Rem,
                a,
                b,
            ) => self.operand(a) && self.operand(b),
            _ => false,
        }
    }

    fn legal(&mut self, stmts: &[Stmt], index: u32, end: Option<u32>) -> bool {
        let mut stepped = false;
        let mut early_step = false;
        let mut written = [None; 16];
        for (slot, s) in stmts.iter().enumerate() {
            let (id, op, e) = match s {
                Stmt::StorePlace(_, p, op, e)
                    if !p.pointer && p.projections.is_empty() && p.ty == Ty::U64 =>
                {
                    (p.root, *op, e)
                }
                Stmt::Set(id, e) => (*id, None, e),
                Stmt::Expire(ids) if ids.len() <= 16 => continue,
                _ => return false,
            };
            early_step |= stepped;
            written[slot] = Some(id);
            if Some(id) == end || !self.add(id) || !self.operand(e) {
                return false;
            }
            self.cost += 1;
            if id == index {
                if stepped || !matches!(op, Some(Binary::Add)) || !matches!(e.kind, Logical::U64(1))
                {
                    return false;
                }
                stepped = true;
            }
        }
        if early_step {
            self.offset = None;
        }
        if self
            .invariant
            .is_some_and(|op| written.contains(&Some(op.id)))
        {
            self.invariant = None;
        }
        stepped
    }
}

impl Body<'_, '_> {
    pub(super) fn unroll(&mut self, condition: &Expr, stmts: &[Stmt]) -> Result<bool> {
        if self.loops.factor == Some(1) {
            return Ok(false);
        }
        if self.loops.visits >= self.loops.visit_limit || self.loops.growth >= self.loops.available
        {
            self.loops.exhausted = true;
            return Ok(false);
        }
        let start = self.loops.measure.then(std::time::Instant::now);
        let result = self.unroll_counted(condition, stmts);
        if let Some(t) = start {
            self.loops.ns += t.elapsed().as_nanos();
        }
        result
    }

    fn unroll_counted(&mut self, condition: &Expr, stmts: &[Stmt]) -> Result<bool> {
        self.loops.visits += 1;
        let Logical::Binary(_, Binary::Lt, a, b) = &condition.kind else {
            return Ok(false);
        };
        let Some(index) = variable(a) else {
            return Ok(false);
        };
        let end = variable(b);
        if stmts.len() > 16
            || b.ty != Ty::U64
            || (end.is_none() && !matches!(b.kind, Logical::U64(_)))
        {
            return Ok(false);
        }
        let mut census = Census {
            ids: [0; 16],
            count: 0,
            cost: 0,
            bound_index: index,
            offset: None,
            invariant: None,
        };
        if !census.add(index)
            || end.is_some_and(|id| !census.add(id))
            || !census.legal(stmts, index, end)
            || !census.ids[..census.count]
                .iter()
                .all(|id| matches!(self.locals[*id as usize], Local::Scalar(_, I64)))
        {
            return Ok(false);
        }
        let Local::Scalar(counter, _) = self.locals[index as usize] else {
            unreachable!()
        };
        let start = self.fb.use_var(counter);
        let limit = self.one(b)?;
        let trip = self
            .literal_word(start)
            .zip(self.literal_word(limit))
            .map(|(i, n)| n.saturating_sub(i));
        if self.loops.reductions && self.loops.factor.is_none() {
            self.loops.split_visits += 1;
            let start_time = self.loops.measure.then(std::time::Instant::now);
            let mut applied = false;
            if let Some(plan) = split::Sum::of(stmts, index) {
                let growth = plan.expansion();
                if trip.is_some_and(|n| n < 8) || self.loops.growth + growth > self.loops.available {
                    self.loops.split_refused += 1;
                } else {
                    self.loops.split += 1;
                    self.loops.split_growth += growth;
                    self.loops.growth += growth;
                    plan.emit(self, index, start, limit);
                    applied = true;
                }
            }
            if let Some(t) = start_time {
                self.loops.split_ns += t.elapsed().as_nanos();
            }
            if applied {
                // The original loop remains the fallback and scalar tail.
                return Ok(false);
            }
        }
        let Some(shape) = choose(trip, census.cost, census.count as u32, self.loops.factor) else {
            self.loops.declined += 1;
            return Ok(false);
        };
        let growth = match shape {
            Shape::Full(n) => n.saturating_sub(1) * census.cost,
            Shape::Chunk(k) => {
                k * census.cost
                    + 8
                    + if census.offset.is_some() { k + 4 } else { 0 }
                    + if census.invariant.is_some() { 10 } else { 0 }
            }
        };
        if self.loops.growth + growth > self.loops.available {
            self.loops.exhausted = true;
            return Ok(false);
        }
        self.loops.growth += growth;
        match shape {
            Shape::Full(n) => {
                self.loops.full += 1;
                for _ in 0..n {
                    self.block(stmts, None)?;
                }
                Ok(true)
            }
            Shape::Chunk(width) => {
                self.loops.partial += 1;
                let head = self.fb.create_block();
                let run = self.fb.create_block();
                let tail = self.fb.create_block();
                // The preheader only speculates total scalar arithmetic.
                // The dividend is never written and the divisor is nonzero.
                if let Some(op) = census.invariant {
                    let Local::Scalar(var, _) = self.locals[op.id as usize] else {
                        unreachable!()
                    };
                    let dividend = self.fb.use_var(var);
                    let value = self.unsigned_constant_division(op.op, dividend, op.constant);
                    self.reuse.invariant = Some((op, value));
                }
                // Every index below limit has a representable product when
                // limit <= floor(MAX/stride)+1. Otherwise use the original
                // checked loop, which may exit or trap before any overflow.
                if let Some(op) = census.offset {
                    let max = self.constant(u64::MAX / op.constant + 1);
                    let safe = self
                        .fb
                        .ins()
                        .icmp(IntCC::UnsignedLessThanOrEqual, limit, max);
                    self.fb.ins().brif(safe, head, &[], tail, &[]);
                } else {
                    self.fb.ins().jump(head, &[]);
                }
                self.switch_to(head);
                let i = self.fb.use_var(counter);
                // Wrapping subtraction is just an internal test. A reversed
                // range always exits, even if the wrapped difference is large.
                let ordered = self.fb.ins().icmp(IntCC::UnsignedLessThan, i, limit);
                let left = self.fb.ins().isub(limit, i);
                let k = self.constant(width as u64);
                let fits = self
                    .fb
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, left, k);
                let enough = self.fb.ins().band(ordered, fits);
                self.fb.ins().brif(enough, run, &[], tail, &[]);
                self.switch_to(run);
                // Derive successive byte offsets by addition within a
                // complete chunk. Never compute the one-past product.
                let stride = census.offset.map(|op| self.constant(op.constant));
                if let (Some(op), Some(k)) = (census.offset, stride) {
                    self.reuse.offset = Some((op, self.fb.ins().imul(i, k)));
                }
                for lane in 0..width {
                    self.block(stmts, None)?;
                    if lane + 1 < width
                        && let (Some((op, v)), Some(k)) = (self.reuse.offset, stride)
                    {
                        self.reuse.offset = Some((op, self.fb.ins().iadd(v, k)));
                    }
                }
                self.reuse = Reuse::default();
                self.fb.ins().jump(head, &[]);
                self.switch_to(tail);
                Ok(false)
            }
        }
    }
}

#[test]
fn choose_full_partial_and_scalar() {
    assert_eq!(choose(Some(4), 8, 3, None), Some(Shape::Full(4)));
    assert_eq!(choose(Some(0), 8, 3, None), Some(Shape::Full(0)));
    assert_eq!(choose(Some(u64::MAX), 8, 3, None), Some(Shape::Chunk(4)));
    assert_eq!(choose(None, 24, 8, None), Some(Shape::Chunk(2)));
    assert_eq!(choose(None, 30, 8, None), None);
    assert_eq!(choose(Some(5), 8, 3, Some(1)), None);
    assert_eq!(choose(None, 8, 3, Some(2)), Some(Shape::Chunk(2)));
    for k in [2, 4] {
        for start in [0, 1, 7, u64::MAX - 4, u64::MAX] {
            for end in [0, 1, 2, 3, 4, 5, 9, u64::MAX - 1, u64::MAX] {
                assert_eq!(
                    start < end && end.wrapping_sub(start) >= k,
                    start.checked_add(k).is_some_and(|v| v <= end)
                );
            }
        }
    }
}
