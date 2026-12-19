//! Version product loops under a bound on the invariant extent. Only
//! nonaddressed scalar inputs are tested before entry. The fast copy
//! discharges individual arithmetic sites, leaving all other effects
//! and checks in place. The slow copy starts at the original test.
use super::{Binary, Body, Expr, I64, InstBuilder, IntCC, Local, Logical, Result, Stmt, Ty};
use super::unroll::{increment, variable};

const LIMIT: u64 = u32::MAX as u64;
const WORK: usize = 128;

#[derive(Default)]
pub(in crate::compiler::native) struct Counts {
    pub visits: usize,
    pub growth: usize,
    pub versions: usize,
    pub checks: usize,
    pub refused: usize,
    pub ns: u128,
    pub detail: String,
}

struct Test {
    index: u32,
    extent: u32,
    square: Option<u32>,
    strict: bool,
}

fn test(expr: &Expr) -> Option<Test> {
    let Logical::Binary(_, op, a, b) = &expr.kind else { return None };
    let (left, right) = match op {
        Binary::Lt | Binary::Le => (a, b),
        Binary::Gt | Binary::Ge => (b, a),
        _ => return None,
    };
    let (index, square) = match &left.kind {
        Logical::Binary(site, Binary::Mul, x, y) if variable(x)? == variable(y)? =>
            (variable(x)?, Some(*site)),
        _ => (variable(left)?, None),
    };
    Some(Test { index, extent: variable(right)?, square, strict: matches!(op, Binary::Lt | Binary::Gt) })
}

#[derive(Default)]
struct Analysis {
    // These bounds last only while the corresponding variable is
    // protected against writes, including through enclosing loops.
    bounds: Vec<(u32, u64)>,
    order: Vec<(u32, u32)>,
    sites: Vec<(u32, Binary)>,
    work: usize,
}

impl Analysis {
    fn charge(&mut self, n: usize) -> Option<()> {
        self.work += n;
        (self.work <= WORK).then_some(())
    }

    fn upper(&self, id: u32) -> Option<u64> {
        self.bounds.iter().find_map(|&(v, high)| (id == v).then_some(high))
    }

    fn protect(&mut self, b: &Body<'_, '_>, id: u32, upper: u64) -> Option<()> {
        if self.upper(id).is_some() || b.addressed.contains(&id)
            || !matches!(b.locals[id as usize], Local::Scalar(_, I64))
        {
            return None;
        }
        self.bounds.push((id, upper));
        Some(())
    }

    fn record(&mut self, site: u32, op: Binary) {
        if site != u32::MAX {
            self.sites.push((site, op));
        }
    }

    // Nonnegative addition and multiplication are monotone when they
    // complete. This fact never authorizes moving or omitting an operand.
    fn ge(&self, x: &Expr, y: &Expr, fuel: u8) -> bool {
        if fuel == 0 { return false; }
        if let (Some(a), Some(b)) = (variable(x), variable(y)) {
            return self.upper(a).is_some() && (a == b || self.order.contains(&(a, b)));
        }
        match (&x.kind, &y.kind) {
            (Logical::U64(a), Logical::U64(b)) => a >= b,
            (Logical::Binary(_, op @ (Binary::Add | Binary::Mul), a, b),
             Logical::Binary(_, other, c, d)) if op == other =>
                self.ge(a, c, fuel - 1) && self.ge(b, d, fuel - 1),
            (Logical::Binary(_, Binary::Mul, a, b), _) => {
                (matches!(a.kind, Logical::U64(1..)) && self.ge(b, y, fuel - 1))
                    || (matches!(b.kind, Logical::U64(1..)) && self.ge(a, y, fuel - 1))
            }
            _ => false,
        }
    }

    // MAX is the conservative upper bound for an unknown U64 on
    // successful evaluation. None rejects the entire version.
    fn expr(&mut self, e: &Expr) -> Option<u64> {
        self.charge(1)?;
        match &e.kind {
            Logical::U64(x) => return Some(*x),
            Logical::Bool(_) => {}
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() =>
                return Some(self.upper(p.root).unwrap_or(u64::MAX)),
            Logical::Binary(site, op, a, b) => {
                let x = self.expr(a)?;
                let y = self.expr(b)?;
                if e.ty == Ty::U64 {
                    let max = match op {
                        Binary::Add => x.checked_add(y),
                        Binary::Mul => x.checked_mul(y),
                        Binary::Sub if self.ge(a, b, 8) => Some(x),
                        _ => None,
                    };
                    if let Some(max) = max {
                        self.record(*site, *op);
                        return Some(max);
                    }
                }
            }
            Logical::SliceIndex(base, index, _) | Logical::SliceAt(base, index, _) => {
                if !matches!(e.ty, Ty::Unsigned(_) | Ty::Bool | Ty::Borrow { .. }) {
                    return None;
                }
                self.expr(base)?;
                self.expr(index)?;
            }
            // Unit calls have no return area to charge twice. Their
            // operands cannot form a new address of a protected variable.
            Logical::Call(call) if e.ty == Ty::Unit && call.args.len() <= 8 => {
                self.charge(6)?;
                for arg in &call.args {
                    if !matches!(arg.ty, Ty::Unsigned(_) | Ty::Bool | Ty::Borrow { .. }) {
                        return None;
                    }
                    self.expr(arg)?;
                }
            }
            _ => return None,
        }
        Some(u64::MAX)
    }

    fn block(&mut self, b: &Body<'_, '_>, body: &[Stmt]) -> Option<()> {
        for (i, statement) in body.iter().enumerate() {
            self.charge(1)?;
            match statement {
                Stmt::If(condition, yes, no) => {
                    self.expr(condition)?;
                    let saved = self.order.len();
                    if let Logical::Binary(_, op, x, y) = &condition.kind
                        && let (Some(a), Some(c)) = (variable(x), variable(y))
                        && self.upper(a).is_some() && self.upper(c).is_some()
                    {
                        match op {
                            Binary::Gt | Binary::Ge => self.order.push((a, c)),
                            Binary::Lt | Binary::Le => self.order.push((c, a)),
                            _ => {}
                        }
                    }
                    self.block(b, yes)?;
                    self.order.truncate(saved);
                    self.block(b, no)?;
                }
                Stmt::Set(id, value) if self.upper(*id).is_none() => {
                    self.expr(value)?;
                }
                Stmt::StorePlace(_, p, _, value)
                    if p.projections.is_empty() && self.upper(p.root).is_none() =>
                {
                    self.expr(value)?;
                }
                Stmt::While(condition, nested, _) => {
                    let inner = test(condition)?;
                    if inner.square.is_some() && !matches!(body[..i].last(),
                        Some(Stmt::Set(id, Expr { kind: Logical::U64(n), .. }))
                            if *id == inner.index && *n <= LIMIT)
                    {
                        return None;
                    }
                    self.induction(b, inner, nested)?;
                }
                Stmt::Eval(e) => { self.expr(e)?; }
                Stmt::Expire(ids) if ids.len() <= 16 => {}
                _ => return None,
            }
        }
        Some(())
    }

    fn induction(&mut self, b: &Body<'_, '_>, t: Test, body: &[Stmt]) -> Option<()> {
        self.charge(5)?;
        let saved = self.bounds.len();
        let high = self.upper(t.extent)?.checked_sub(u64::from(t.strict))?;
        let max = if let Some(site) = t.square {
            // The first test is covered by the entry guard or a
            // dominating constant. The latch must reestablish this.
            self.record(site, Binary::Mul);
            high.isqrt()
        } else {
            high
        };
        self.protect(b, t.index, max)?;
        let next = match super::scan::body(body) {
            [Stmt::Set(copy, from), step, rest @ ..]
                if variable(from) == Some(t.index) && increment(step, true) == Some(t.index) =>
            {
                self.protect(b, *copy, max)?;
                let next = self.step(step, t.index, max)?;
                self.bounds[saved].1 = next;
                self.block(b, rest)?;
                next
            }
            [rest @ .., step] => {
                self.block(b, rest)?;
                self.step(step, t.index, max)?
            }
            _ => return None,
        };
        if t.square.is_some() && next > LIMIT { return None; }
        self.bounds.truncate(saved);
        Some(())
    }

    fn step(&mut self, step: &Stmt, index: u32, max: u64) -> Option<u64> {
        let Stmt::StorePlace(site, p, op, value) = step else { return None };
        if p.root != index || p.pointer || !p.projections.is_empty() || p.ty != Ty::U64 {
            return None;
        }
        match op {
            Some(Binary::Add) => {
                let next = max.checked_add(self.expr(value)?)?;
                self.record(*site, Binary::Add);
                Some(next)
            }
            None if increment(step, true) == Some(index) => self.expr(value),
            _ => None,
        }
    }
}

impl Body<'_, '_> {
    pub(super) fn extent_guard(&mut self, condition: &Expr, body: &[Stmt]) -> Result<bool> {
        if !self.loops.extentguards || self.abi.proved_arithmetic
            || self.loops.visits >= self.loops.visit_limit || body.len() > 24
            || self.loops.growth + 16 > self.loops.available
        {
            return Ok(false);
        }
        let Some(t) = test(condition) else { return Ok(false) };
        let start = self.loops.measure.then(std::time::Instant::now);
        self.loops.visits += 1;
        self.loops.extent.visits += 1;
        let mut a = Analysis::default();
        let bound = t.extent;
        let initial = t.square.map(|_| t.index);
        let valid = a.protect(self, bound, LIMIT)
            .and_then(|_| a.induction(self, t, body)).is_some();
        if let Some(start) = start {
            self.loops.extent.ns += start.elapsed().as_nanos();
        }
        if !valid { return Ok(false); }
        a.sites.retain(|&(site, op)| !self.proved_operation(op, site));
        if a.sites.len() < 3 || !a.sites.iter().any(|&(_, op)| op == Binary::Mul) {
            return Ok(false);
        }
        let cost = a.work + 8;
        if cost > a.sites.len() * 16 || self.loops.growth + cost > self.loops.available {
            self.loops.extent.refused += 1;
            return Ok(false);
        }
        self.loops.growth += cost;
        self.loops.extent.growth += cost;
        self.loops.extent.versions += 1;
        self.loops.extent.checks += a.sites.len();
        if self.loops.measure && self.loops.extent.detail.len() < 4096 {
            use std::fmt::Write;
            let detail = &mut self.loops.extent.detail;
            if !detail.is_empty() { detail.push('|'); }
            write!(detail, "local{bound}=extent-checks({})", a.sites.len()).unwrap();
        }
        let mut within = |id: u32| {
            let Local::Scalar(v, I64) = self.locals[id as usize] else { unreachable!() };
            let value = self.fb.use_var(v);
            self.fb.ins().icmp_imm_s(IntCC::UnsignedLessThanOrEqual, value, LIMIT as i64)
        };
        let mut safe = within(bound);
        if let Some(i) = initial {
            let small = within(i);
            safe = self.fb.ins().band(safe, small);
        }
        let fast = self.fb.create_block();
        let slow = self.fb.create_block();
        let exit = self.fb.create_block();
        self.fb.ins().brif(safe, fast, &[], slow, &[]);
        // Scope facts to this version only. Nested loops were checked as
        // part of the same tree. Neither copy may recursively version it.
        self.loops.extentguards = false;
        self.switch_to(fast);
        self.loops.extent_sites = a.sites;
        self.scalar_loop(condition, body)?;
        self.loops.extent_sites.clear();
        self.fb.ins().jump(exit, &[]);
        self.switch_to(slow);
        self.scalar_loop(condition, body)?;
        self.fb.ins().jump(exit, &[]);
        self.switch_to(exit);
        self.loops.extentguards = true;
        Ok(true)
    }
}
