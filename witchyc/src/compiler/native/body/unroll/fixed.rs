//! Expand short array loops including nests with a different exact trip
//! count in each outer iteration. Simulate only the scalar control values.
//! Every other operation uses the original statement, site and order.
use super::super::{Place, Projection};
use super::{Binary, Body, Expr, I64, Local, Logical, Result, Stmt, Ty, ascending, variable};

enum Step<'s> {
    Word(u32, u64),
    Original(&'s Stmt),
}

struct Plan<'s, 'a> {
    locals: &'a [Local],
    known: Vec<(u32, u64)>,
    steps: Vec<Step<'s>>,
    indexed: bool,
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
                if self.atom(value)? >= u64::from(*length) {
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
                Stmt::Set(_, e) => e.ty == Ty::F64,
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
        self.loops.full += 1;
        self.loops.growth += plan.steps.len();
        self.loops.record("fixed-array", None);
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
