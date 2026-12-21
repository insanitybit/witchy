//! Expand short array loops including nests with a different exact trip
//! count in each outer iteration. Simulate only the scalar control values.
//! Every other operation uses the original statement, site and order.
use super::super::{Place, Projection};
use super::{Binary, Body, Expr, I64, Local, Logical, Result, Stmt, Ty, ascending, variable};
use crate::compiler::logical_body::Reach;

enum Step<'s> {
    Word(u32, u64),
    Original(&'s Stmt),
}

struct Plan<'s, 'a> {
    locals: &'a [Local],
    known: Vec<(u32, u64)>,
    steps: Vec<Step<'s>>,
    indexed: bool,
    indirect: bool,
    iterations: usize,
    available: usize,
    fuel: usize,
}

impl<'s> Plan<'s, '_> {
    fn spend(&mut self, n: usize) -> Option<()> {
        if n > self.fuel {
            self.fuel = 0;
            return None;
        }
        self.fuel -= n;
        Some(())
    }

    fn known(&self, id: u32) -> Option<u64> {
        self.known.iter().find(|(i, _)| *i == id).map(|&(_, v)| v)
    }

    fn atom(&self, e: &Expr) -> Option<u64> {
        if e.ty != Ty::U64 {
            return None;
        }
        match e.kind {
            Logical::U64(n) => Some(n),
            _ => self.known(variable(e)?),
        }
    }

    fn place(&mut self, p: &Place) -> Option<()> {
        if !matches!(p.ty, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) {
            return None;
        }
        self.spend(p.projections.len())?;
        for part in &p.projections {
            if let Projection::Index { value, length, .. } = part {
                if self.atom(value)? >= u64::from(length.fixed()) {
                    return None;
                }
                self.indexed = true;
            }
        }
        Some(())
    }

    // No calls, control flow, moves or address-taking. Any operation
    // that might fail stays in the original statement at its own site.
    fn expression(&mut self, e: &Expr, depth: usize) -> Option<()> {
        self.spend(1)?;
        if depth == 0 || !matches!(e.ty, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) {
            return None;
        }
        match &e.kind {
            Logical::U64(_) => {}
            Logical::ReadPlace(p) => self.place(p)?,
            Logical::Widen(x) => self.expression(x, depth - 1)?,
            Logical::SliceIndex(slice, at, _) => {
                self.slice(slice)?;
                self.expression(at, depth - 1)?;
            }
            Logical::Float(_, args) | Logical::Bits(_, _, args) | Logical::Signed(_, args) => {
                for arg in args {
                    self.expression(arg, depth - 1)?;
                }
            }
            Logical::Binary(_, op, a, b) if !matches!(op, Binary::And | Binary::Or) => {
                self.expression(a, depth - 1)?;
                self.expression(b, depth - 1)?;
            }
            _ => return None,
        }
        Some(())
    }

    // An indexed gather or scatter is still performed in source order.
    // The index in the fixed array is constant. The value it supplies
    // may be out of range, repeated, or depend on an earlier write.
    fn slice(&mut self, e: &Expr) -> Option<()> {
        let Logical::ReadPlace(p) = &e.kind else {
            return None;
        };
        if p.pointer
            || !p.projections.is_empty()
            || !matches!(self.locals[p.root as usize], Local::Words(a, b) if b == a + 2)
        {
            return None;
        }
        self.indirect = true;
        self.spend(2)
    }

    // Leave a conditional update in place. It may change an ordinary
    // accumulator, but never a simulated scalar, the induction variable
    // or the bound. Do not flatten conditional checks into speculation.
    fn guarded(&mut self, arm: &[Stmt]) -> Option<()> {
        if arm.len() > 3 {
            return None;
        }
        self.spend(arm.len())?;
        for stmt in arm {
            let (id, value) = match stmt {
                Stmt::Set(id, e) => (*id, e),
                Stmt::StorePlace(_, p, _, e) if !p.pointer && p.projections.is_empty() => {
                    (p.root, e)
                }
                Stmt::Expire(ids) if ids.len() <= 8 => {
                    if ids.iter().any(|id| self.known(*id).is_some()) {
                        return None;
                    }
                    continue;
                }
                _ => return None,
            };
            if self.known(id).is_some() {
                return None;
            }
            if let Logical::Aggregate(fields) = &value.kind {
                if fields.len() > 4 {
                    return None;
                }
                for field in fields {
                    self.expression(field, 8)?;
                }
            } else {
                self.expression(value, 8)?;
            }
        }
        Some(())
    }

    fn word(&self, e: &Expr) -> Option<u64> {
        if let Logical::Binary(_, op, a, b) = &e.kind
            && e.ty == Ty::U64
        {
            let x = self.atom(a)?;
            let y = self.atom(b)?;
            return match op {
                Binary::Add => x.checked_add(y),
                Binary::Sub => x.checked_sub(y),
                Binary::Mul => x.checked_mul(y),
                _ => None,
            };
        }
        self.atom(e)
    }

    fn statement(&mut self, stmt: &'s Stmt, depth: usize) -> Option<()> {
        self.spend(1)?;
        let (id, op, e) = match stmt {
            Stmt::Set(
                id,
                Expr {
                    kind: Logical::SliceAt(slice, at, Reach::Trap(_)),
                    ..
                },
            ) if matches!(self.locals[*id as usize], Local::Scalar(_, I64)) => {
                self.slice(slice)?;
                self.expression(at, 12)?;
                self.known.retain(|(i, _)| i != id);
                self.steps.push(Step::Original(stmt));
                return Some(());
            }
            Stmt::If(test, yes, no) => {
                self.expression(test, 8)?;
                self.guarded(yes)?;
                self.guarded(no)?;
                self.indirect = true;
                self.steps.push(Step::Original(stmt));
                return Some(());
            }
            Stmt::Set(id, e) if matches!(self.locals[*id as usize], Local::Scalar(..)) => {
                (*id, None, e)
            }
            Stmt::StorePlace(_, p, op, e) => {
                self.place(p)?;
                if p.pointer || !p.projections.is_empty() {
                    self.expression(e, 12)?;
                    self.steps.push(Step::Original(stmt));
                    return Some(());
                }
                (p.root, *op, e)
            }
            Stmt::Expire(ids) => {
                self.spend(ids.len())?;
                self.known.retain(|(id, _)| !ids.contains(id));
                self.steps.push(Step::Original(stmt));
                return Some(());
            }
            Stmt::While(test, body, _) if depth > 0 => {
                let (i, end) = ascending(test, true)?;
                return self.walk(variable(i)?, end, body, depth - 1);
            }
            _ => return None,
        };
        self.expression(e, 12)?;
        // Only values held in SSA locals can be used to decide a branch.
        // A projected or indirect store cannot change those values.
        let word = if e.ty == Ty::U64 && matches!(self.locals[id as usize], Local::Scalar(_, I64)) {
            match op {
                None => self.word(e),
                Some(Binary::Add) => self
                    .known(id)
                    .zip(self.atom(e))
                    .and_then(|(x, y)| x.checked_add(y)),
                _ => None,
            }
        } else {
            None
        };
        self.known.retain(|(i, _)| *i != id);
        if let Some(value) = word {
            if self.known.len() >= 16 {
                return None;
            }
            self.known.push((id, value));
            self.steps.push(Step::Word(id, value));
        } else {
            self.steps.push(Step::Original(stmt));
        }
        Some(())
    }

    fn walk(&mut self, id: u32, end: &Expr, body: &'s [Stmt], depth: usize) -> Option<()> {
        self.spend(1)?;
        let start = self.known(id)?;
        let limit = self.atom(end)?;
        if limit.saturating_sub(start) > 8 || body.len() > 32 {
            return None;
        }
        for i in start..limit {
            self.iterations += 1;
            if self.iterations > 32 {
                return None;
            }
            for s in body {
                if self.steps.len() >= self.available {
                    return None;
                }
                self.statement(s, depth)?;
            }
            // Check the whole backedge, including nested assignments.
            if self.known(id)? != i + 1 || self.atom(end)? != limit {
                return None;
            }
        }
        Some(())
    }
}

impl Body<'_, '_> {
    pub(super) fn fixed_loop(&mut self, id: u32, end: &Expr, body: &[Stmt]) -> Result<bool> {
        if body.len() > 32
            || !body.iter().any(|s| match s {
                Stmt::While(..) => true,
                Stmt::StorePlace(_, p, ..) => !p.projections.is_empty() || p.ty == Ty::F64,
                Stmt::Set(_, e) => e.ty == Ty::F64 || matches!(e.kind, Logical::SliceAt(..)),
                _ => false,
            })
        {
            return Ok(false);
        }
        let mut read = |id: u32| {
            let Local::Scalar(var, I64) = self.locals[id as usize] else {
                return None;
            };
            let value = self.fb.use_var(var);
            self.literal_word(value)
        };
        let Some(start) = read(id) else {
            return Ok(false);
        };
        let bound = variable(end);
        let Some(limit) = (match end.kind {
            Logical::U64(n) => Some(n),
            _ => bound.and_then(read),
        }) else {
            return Ok(false);
        };
        if !(1..=8).contains(&limit.saturating_sub(start)) {
            return Ok(false);
        }
        let fuel = (self.loops.fixed_budget - self.loops.fixed_visits).min(2048);
        let mut plan = Plan {
            locals: &self.locals,
            known: vec![(id, start)],
            steps: Vec::new(),
            indexed: false,
            indirect: false,
            iterations: 0,
            available: self.loops.available - self.loops.growth,
            fuel,
        };
        if let Some(bound) = bound {
            plan.known.push((bound, limit));
        }
        let ok = plan.walk(id, end, body, 2).is_some();
        self.loops.fixed_visits += fuel - plan.fuel;
        if !ok || !plan.indexed {
            return Ok(false);
        }
        let growth = if plan.indirect {
            // Charge the expressions, address checks and both arms as
            // well as the statements for these potentially larger copies.
            let cost = fuel - plan.fuel;
            if plan.iterations > 4 || cost > 192 || cost > plan.available {
                return Ok(false);
            }
            cost
        } else {
            plan.steps.len()
        };
        self.loops.full += 1;
        self.loops.growth += growth;
        self.loops.record(
            if plan.indirect {
                "fixed-indirect"
            } else {
                "fixed-array"
            },
            None,
        );
        self.loops.fixed_offsets = true;
        for step in plan.steps {
            match step {
                Step::Word(local, value) => {
                    let literal = self.constant(value);
                    self.set(local, &[literal])?;
                }
                Step::Original(statement) => {
                    self.block(std::slice::from_ref(statement), None)?;
                }
            }
        }
        self.loops.fixed_offsets = false;
        Ok(true)
    }
}
