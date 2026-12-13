//! Select an invariant scalar condition once before a loop, or peel
//! the first iteration when it establishes a constant predicate. Neither
//! original branch is speculated. Both versions retain the original
//! test, including its zero-trip path, and lower through the ordinary
//! loop machinery under the same module budget.
use super::{Binary, Body, Expr, Function, I64, InstBuilder, Local, Logical, Result, Stmt, Ty};

use crate::compiler::logical_body::Bits;

const HELPER_WORK: usize = 14;

#[derive(Default)]
struct Census<'a> {
    functions: &'a [Function],
    defined: Option<u64>,
    needs_entry: bool,
    divisions: u8,
    unresolved: bool,
    calls: bool,
    peel_root: Option<u32>,
    wrote_flag: bool,
    backedges: u8,
    inputs: [u32; 32],
    count: usize,
    work: usize,
}

#[derive(Clone, Copy)]
pub(in crate::compiler::native) struct GuardSummary {
    work: u8,
    needs_entry: bool,
    divisions: u8,
}

// Publish only complete scalar summaries. A caller may use a
// published result but never an assumption about a pending callee.
// Consequently recursive components cannot bootstrap their own facts.
pub(in crate::compiler::native) fn summarize(
    plan: &crate::compiler::instances::Plan,
    functions: &mut [Function],
    mut remaining: usize,
) {
    let mut pending = Vec::new();
    let mut visit = |i: usize, functions: &mut [Function]| {
        let f = &plan.instances[i].function;
        if !matches!(f.result, Ty::Bool | Ty::Unsigned(_))
            || f.contract.is_some()
            || !(1..=4).contains(&f.params.len())
            || !f.params.iter().all(|ty| matches!(ty, Ty::Bool | Ty::Unsigned(_)))
        {
            return false;
        }
        if f.suspends || !f.addressed.is_empty() || remaining < HELPER_WORK {
            return false;
        }
        let mut census = Census {
            functions,
            defined: Some((1u64 << f.params.len()) - 1),
            ..Default::default()
        };
        let proved = census.helper_body(&f.body) == Some(true);
        remaining -= census.work.min(HELPER_WORK);
        if proved {
            functions[i].guard_summary = Some(GuardSummary {
                work: census.work as u8,
                needs_entry: census.needs_entry,
                divisions: census.divisions,
            });
            false
        } else {
            census.unresolved
        }
    };
    // Reverse discovery usually sees callees first. Retry only blocked
    // summaries, including calls to shared earlier specializations.
    for i in (0..functions.len()).rev() {
        if visit(i, functions) {
            pending.push(i);
        }
    }
    for _ in 0..5 {
        let before = pending.len();
        pending.retain(|&i| visit(i, functions));
        if pending.len() == before {
            break;
        }
    }
}

// Possible values of the tested flag on paths reaching a statement.
// Zero denotes no fallthrough. Union at joins retains disagreement.
const CLEAR: u8 = 1;
const SET: u8 = 2;
const UNKNOWN: u8 = CLEAR | SET;

// An unrolled exit evaluates the original scalar expression in place, so it
// needs the cost and dependencies but no proof of safe speculation.
pub(super) fn exit_expression(
    functions: &[Function], locals: &[Local], e: &Expr,
) -> Option<(usize, bool, u8, impl Iterator<Item = u32> + use<>)> {
    let mut c = Census { functions, ..Default::default() };
    c.expr(locals, e, true)?;
    Some((c.work, c.calls, c.divisions, c.inputs.into_iter().take(c.count)))
}

impl Census<'_> {
    fn charge(&mut self, amount: usize) -> Option<()> {
        self.work += amount;
        let limit = if self.defined.is_some() { HELPER_WORK } else { 64 };
        (self.work <= limit).then_some(())
    }

    // True means every path returned. Each accepted statement charges at
    // least one expression. Both arms contribute work and entry restrictions,
    // but a branch-local definition cannot establish a fact after the join.
    fn helper_body(&mut self, stmts: &[Stmt]) -> Option<bool> {
        for stmt in super::scan::body(stmts) {
            match stmt {
                Stmt::Set(id, init) => {
                    self.expr(&[], init, true)?;
                    let bit = 1u64.checked_shl(*id)?;
                    let defined = self.defined.as_mut()?;
                    if *defined & bit != 0 {
                        return None;
                    }
                    *defined |= bit;
                }
                Stmt::If(test, yes, no) => {
                    self.expr(&[], test, true)?;
                    let incoming = self.defined;
                    let taken = self.helper_body(yes)?;
                    self.defined = incoming;
                    let skipped = self.helper_body(no)?;
                    self.defined = incoming;
                    if taken && skipped {
                        return Some(true);
                    }
                }
                Stmt::Return(value, drops, _) if drops.is_empty() => {
                    self.expr(&[], value, true)?;
                    return Some(true);
                }
                _ => return None,
            }
        }
        Some(false)
    }

    fn guard_or_write(&mut self, locals: &[Local], id: u32, guard: bool) -> Option<()> {
        if !matches!(locals.get(id as usize), Some(Local::Scalar(_, I64))) {
            return None;
        }
        // The guard is visited first. Record only its distinct roots,
        // independent of the numbering of unrelated locals in the caller.
        if self.inputs[..self.count].contains(&id) {
            return guard.then_some(());
        }
        if guard {
            *self.inputs.get_mut(self.count)? = id;
            self.count += 1;
        }
        Some(())
    }

    fn expr(&mut self, locals: &[Local], e: &Expr, guard: bool) -> Option<()> {
        self.charge(1)?;
        if !matches!(e.ty, Ty::Bool | Ty::Unsigned(_)) {
            return None;
        }
        match &e.kind {
            Logical::U64(_) | Logical::Bool(_) => {}
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                if let Some(defined) = self.defined {
                    if defined & 1u64.checked_shl(p.root)? == 0 {
                        return None;
                    }
                } else if guard {
                    self.guard_or_write(locals, p.root, true)?;
                } else if !matches!(locals.get(p.root as usize), Some(Local::Scalar(_, I64))) {
                    return None;
                }
            }
            Logical::Call(call) if guard && call.contract_site.is_none() => {
                let Some(summary) = self.functions.get(call.instance? as usize)?.guard_summary else {
                    self.unresolved = true;
                    return None;
                };
                self.charge(usize::from(summary.work))?;
                self.needs_entry |= summary.needs_entry;
                self.calls = true;
                self.divisions = self.divisions.saturating_add(summary.divisions);
                // Even unused inputs are evaluated. Include their
                // entry requirements and check their stability too.
                for arg in &call.args {
                    self.expr(locals, arg, true)?;
                }
            }
            Logical::Not(x) | Logical::Widen(x) => self.expr(locals, x, guard)?,
            Logical::Binary(_, op, a, b) => {
                if guard && super::unroll::variable_division(*op, b) {
                    self.divisions += 1;
                }
                if guard
                    && !matches!(
                        op,
                        Binary::Eq
                            | Binary::Ne
                            | Binary::Lt
                            | Binary::Le
                            | Binary::Gt
                            | Binary::Ge
                            | Binary::And
                            | Binary::Or
                    )
                {
                    if !matches!(op, Binary::Add | Binary::Sub | Binary::Mul | Binary::Div | Binary::Rem) {
                        return None;
                    }
                    self.needs_entry = true;
                }
                self.expr(locals, a, guard)?;
                self.expr(locals, b, guard)?;
            }
            Logical::Bits(_, op, args) if args.len() <= 2 => {
                if guard && matches!(op, Bits::Shl | Bits::Shr) {
                    self.needs_entry = true;
                } else if guard && !matches!(
                    op,
                    Bits::And | Bits::Or | Bits::Xor | Bits::Not | Bits::WrapAdd
                        | Bits::WrapSub | Bits::WrapMul | Bits::MulHigh
                        | Bits::TrailingZeros | Bits::CountOnes
                ) {
                    return None;
                }
                for arg in args {
                    self.expr(locals, arg, guard)?;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn block(&mut self, locals: &[Local], stmts: &[Stmt], mut flags: u8) -> Option<u8> {
        for stmt in stmts {
            self.charge(1)?;
            match stmt {
                Stmt::StorePlace(_, p, None, e)
                    if Some(p.root) == self.peel_root && !p.pointer && p.projections.is_empty() =>
                {
                    let Logical::Bool(flag) = e.kind else { return None };
                    self.charge(1)?;
                    self.wrote_flag = true;
                    if flags != 0 {
                        flags = if flag { SET } else { CLEAR };
                    }
                }
                Stmt::StorePlace(_, p, _, e) if !p.pointer && p.projections.is_empty() => {
                    self.guard_or_write(locals, p.root, false)?;
                    self.expr(locals, e, false)?;
                }
                Stmt::Set(id, e) => {
                    self.guard_or_write(locals, *id, false)?;
                    self.expr(locals, e, false)?;
                }
                Stmt::Expire(ids) if ids.len() <= 16 => {
                    self.charge(ids.len())?;
                    for &id in ids {
                        self.guard_or_write(locals, id, false)?;
                    }
                }
                Stmt::If(test, yes, no) => {
                    // Keep divergent control flow in each version. Count
                    // both paths, including writes and exits on cold edges.
                    self.charge(2)?;
                    self.expr(locals, test, false)?;
                    flags = self.block(locals, yes, flags)? | self.block(locals, no, flags)?;
                }
                Stmt::Continue => {
                    self.backedges |= flags;
                    flags = 0;
                }
                Stmt::Break | Stmt::Trap(_) => flags = 0,
                _ => return None,
            }
        }
        Some(flags)
    }
}

struct Version<'a> {
    guard: &'a Expr,
    needs_entry: bool,
    prefix: &'a [Stmt],
    bindings: &'a [Stmt],
    inverted_bindings: u16,
    arms: [&'a [Stmt]; 2],
    suffix: &'a [Stmt],
    cost: usize,
    steady: Option<bool>,
}

impl Version<'_> {
    // Only bounded scalar statements are copied. Cloning preserves
    // original operation ordinals and local identities.
    fn body(&self, taken: bool) -> Vec<Stmt> {
        // Keep the assignment at its original position on every iteration.
        // Later reads and mutations see exactly the selected guard value.
        let definitions = self.bindings.iter().enumerate().map(|(i, stmt)| {
            let Stmt::Set(id, _) = stmt else { unreachable!() };
            let value = taken ^ (self.inverted_bindings & (1 << i) != 0);
            Stmt::Set(*id, Expr { ty: Ty::Bool, kind: Logical::Bool(value) })
        });
        self.prefix.iter().cloned()
            .chain(definitions)
            .chain(self.arms[usize::from(!taken)].iter().cloned())
            .chain(self.suffix.iter().cloned())
            .collect()
    }
}

// Range lowering can copy the visible index and advance its hidden
// cursor before the source body. Under cursor < limit the first unit
// step fits. The full census separately excludes any guard dependency
// on a destination, so these scalar assignments can stay in the clones.
fn safe_prefix(test: &Expr, prefix: &[Stmt]) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let Logical::Binary(_, Binary::Lt, index, _) = &test.kind else { return false };
    let Logical::ReadPlace(cursor) = &index.kind else { return false };
    if cursor.pointer || !cursor.projections.is_empty() || cursor.ty != Ty::U64 {
        return false;
    }
    let mut stepped = false;
    for stmt in prefix {
        match stmt {
            Stmt::Set(id, e) if *id != cursor.root
                && matches!(&e.kind, Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty()) => {}
            Stmt::StorePlace(_, p, Some(Binary::Add), e)
                if !stepped && p.root == cursor.root && !p.pointer && p.projections.is_empty()
                    && matches!(e.kind, Logical::U64(1)) => stepped = true,
            _ => return false,
        }
    }
    true
}

fn plan<'a>(functions: &[Function], locals: &[Local], test: &Expr, stmts: &'a [Stmt], at: usize) -> Option<Version<'a>> {
    let Stmt::If(guard, yes, no) = &stmts[at] else {
        return None;
    };
    // Normalize total Boolean wrappers and adjacent bindings together.
    // Track each definition relative to the original condition while
    // walking backwards, then convert to the normalized guard below.
    let mut c = Census { functions, ..Default::default() };
    let mut guard = guard;
    let mut split = at;
    let mut inverted = false;
    let mut inverted_bindings = 0u16;
    loop {
        match &guard.kind {
            Logical::Not(x) if x.ty == Ty::Bool => {
                c.charge(1)?;
                inverted = !inverted;
                guard = x;
            }
            Logical::Binary(_, op @ (Binary::Eq | Binary::Ne), a, b)
                if a.ty == Ty::Bool && b.ty == Ty::Bool =>
            {
                let (next, literal) = match (&a.kind, &b.kind) {
                    (Logical::Bool(v), _) => (b, *v),
                    (_, Logical::Bool(v)) => (a, *v),
                    _ => break,
                };
                c.charge(2)?;
                inverted ^= matches!(op, Binary::Eq) != literal;
                guard = next;
            }
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                let Some(Stmt::Set(id, init)) = stmts[..split].last() else { break };
                if p.root != *id || init.ty != Ty::Bool {
                    break;
                }
                // The candidate has at most sixteen statements.
                inverted_bindings = (inverted_bindings << 1) | u16::from(inverted);
                guard = init;
                split -= 1;
            }
            _ => break,
        }
    }
    let (yes, no) = if inverted {
        inverted_bindings = !inverted_bindings;
        (no, yes)
    } else {
        (yes, no)
    };
    let (prefix, bindings) = stmts[..at].split_at(split);
    c.expr(locals, guard, true)?;
    for stmt in bindings {
        let Stmt::Set(id, _) = stmt else { return None };
        c.guard_or_write(locals, *id, false)?;
        c.charge(2)?;
    }
    if c.count == 0 {
        return None;
    }
    // The entry test can establish a site proof. Keep the guard on
    // its original path, after this test and before any possible failure.
    if c.needs_entry && !safe_prefix(test, prefix) {
        return None;
    }
    let before_test = c.work;
    c.expr(locals, test, false)?;
    if c.needs_entry {
        c.charge(c.work - before_test + 2)?;
    }
    let suffix = &stmts[at + 1..];
    // A prefix continue bypasses the choice. Writes before the
    // choice are still forbidden, even when every latch agrees.
    let incoming = c.block(locals, prefix, UNKNOWN)?;
    if let Logical::ReadPlace(p) = &guard.kind {
        c.peel_root = Some(p.root);
    }
    let before_arms = c.work;
    let taken = c.block(locals, yes, incoming & SET)?;
    let skipped = c.block(locals, no, incoming & CLEAR)?;
    let arm_cost = c.work - before_arms;
    let fallthrough = c.block(locals, suffix, taken | skipped)?;
    // Peel only if every repeating path establishes the same value.
    // Break and trap paths have no successor at the loop header.
    let steady = if c.wrote_flag {
        Some(match c.backedges | fallthrough {
            SET => true,
            CLEAR => false,
            _ => return None,
        })
    } else {
        None
    };
    let cost = c.work - arm_cost + 6;
    Some(Version {
        needs_entry: c.needs_entry,
        guard,
        prefix,
        bindings,
        inverted_bindings,
        arms: [yes, no],
        suffix,
        steady,
        cost: if steady.is_some() { c.work + 6 } else { cost },
    })
}

impl Body<'_, '_> {
    fn version_site(&mut self, test: &Expr, at: usize, outcome: &str, cost: usize) {
        use std::fmt::Write as _;
        if !self.loops.measure || self.loops.version_sites.len() >= 4096 { return; }
        let sites = &mut self.loops.version_sites;
        if !sites.is_empty() { sites.push('|'); }
        if let Logical::Binary(id, ..) = &test.kind && *id != u32::MAX {
            write!(sites, "{id}").unwrap();
        } else {
            sites.push_str("loop");
        }
        write!(sites, "#{}:if{at}={outcome}({cost})", self.loops.considered).unwrap();
        if sites.len() >= 4096 { sites.push_str("|limit"); }
    }

    pub(super) fn unswitch(&mut self, test: &Expr, stmts: &[Stmt]) -> Result<bool> {
        if (!self.loops.unswitch && !self.loops.peel)
            || stmts.len() > 16
            || self.loops.visits >= self.loops.visit_limit
        {
            return Ok(false);
        }
        // A varying filter can precede a stable choice. Charge each
        // candidate separately and stop after selecting one split.
        let mut selected = None;
        for (at, stmt) in stmts.iter().enumerate() {
            if self.loops.visits >= self.loops.visit_limit {
                break;
            }
            if !matches!(stmt, Stmt::If(..)) {
                continue;
            }
            self.loops.visits += 1;
            self.loops.considered += 1;
            let start = self.loops.measure.then(std::time::Instant::now);
            let version = plan(self.functions, &self.locals, test, stmts, at);
            if let Some(start) = start {
                self.loops.unswitch_ns += start.elapsed().as_nanos();
            }
            let Some(v) = version else {
                self.version_site(test, at, "variant-or-effectful", 0);
                continue;
            };
            if (v.steady.is_some() && !self.loops.peel)
                || (v.steady.is_none() && !self.loops.unswitch)
                || (v.needs_entry && !self.loops.entryguards)
            {
                self.version_site(test, at, "disabled", v.cost);
                continue;
            }
            if v.cost > 36 || self.loops.growth + v.cost > self.loops.available {
                self.version_site(test, at, if v.cost > 36 { "cost" } else { "growth-budget" }, v.cost);
                self.loops.refused += 1;
                continue;
            }
            let action = if v.steady.is_some() { "peel" } else if v.needs_entry { "guarded" } else { "split" };
            self.version_site(test, at, action, v.cost);
            selected = Some(v);
            break;
        }
        let Some(v) = selected else { return Ok(false) };
        self.loops.growth += v.cost;
        self.loops.unswitch_growth += v.cost;
        if let Some(flag) = v.steady {
            self.loops.peeled += 1;
            let first = self.fb.create_block();
            let rest = self.fb.create_block();
            let exit = self.fb.create_block();
            self.branch(test, first, exit)?;
            self.switch_to(first);
            if self.block(stmts, Some((rest, exit)))? {
                self.fb.ins().jump(rest, &[]);
            }
            self.switch_to(rest);
            let body = v.body(flag);
            self.lower_loop(test, &body)?;
            self.fb.ins().jump(exit, &[]);
            self.switch_to(exit);
            return Ok(true);
        }
        self.loops.unswitched += 1;
        let yes = self.fb.create_block();
        let no = self.fb.create_block();
        let join = self.fb.create_block();
        if v.needs_entry {
            // The test is deterministic scalar code. Repeating its
            // successful evaluation in the selected loop is safe since
            // neither it nor the guard can change any of its inputs.
            let choose = self.fb.create_block();
            self.branch(test, choose, join)?;
            self.switch_to(choose);
            self.loops.guarded_versions += 1;
        }
        self.branch(v.guard, yes, no)?;
        for (entry, taken) in [(yes, true), (no, false)] {
            self.switch_to(entry);
            let body = v.body(taken);
            self.lower_loop(test, &body)?;
            self.fb.ins().jump(join, &[]);
        }
        self.switch_to(join);
        Ok(true)
    }
}
