//! Run the common prefix of four independent floating-point recurrences
//! on two SIMD registers. Keep the original outer loop and all its effects.
//! Prove the next item and all its inputs agree with the prediction or
//! check each input bit for bit before consuming the saved state. This
//! covers changes made by the suffix, NaNs, signed zero, early exit
//! and a last group of fewer than four items.
//! A lane that diverges continues in the original scalar loop unless the
//! only observable result is the final predicate (see mask).
mod mask;
use super::numbers::literal;
use super::{
    Body, Expr, F64, I64, InstBuilder, IntCC, Local, Logical, Result, Stmt, Ty, Value, Variable,
    unroll,
};
use crate::compiler::logical_body::{Binary, Float, Pointee};
use crate::compiler::{logical_body::InstanceCall, logical_place::Place, logical_visit::Visit};
use cranelift_codegen::ir::{condcodes::FloatCC, immediates::Ieee64, types::F64X2};

struct Input {
    id: u32,
    var: Variable,
    literal: bool,
    written: bool,
}

struct Operands<'b> {
    inputs: Vec<Input>,
    locals: &'b [Local],
    dependencies: Vec<u32>,
    item: u32,
    lengths: Vec<usize>,
    cost: usize,
}

struct Plan<'a> {
    inputs: Vec<Input>,
    lengths: Vec<usize>,
    stable: bool,
    item: Variable,
    next: Variable,
    count: Variable,
    bound: u64,
    cc: FloatCC,
    test: &'a [Expr],
    prefix: &'a [Stmt],
    condition: &'a Expr,
    body: &'a [Stmt],
    suffix: &'a [Stmt],
    cost: usize,
}

// A direct shared view in two SSA words has a stable descriptor. Each
// element of the live slice is initialized, including unused tail lanes.
fn shared_slice(locals: &[Local], e: &Expr) -> Option<(u32, usize)> {
    let Ty::Borrow {
        mutable: false,
        pointee: Pointee::Slice(_),
    } = e.ty
    else {
        return None;
    };
    let Logical::ReadPlace(p) = &e.kind else {
        return None;
    };
    match locals[p.root as usize] {
        Local::Words(a, b) if !p.pointer && p.projections.is_empty() && b == a + 2 => {
            Some((p.root, a + 1))
        }
        _ => None,
    }
}

fn scalar(locals: &[Local], id: u32, ty: cranelift_codegen::ir::Type) -> Option<Variable> {
    match locals[id as usize] {
        Local::Scalar(v, t) if ty == t => Some(v),
        _ => None,
    }
}

impl Operands<'_> {
    fn input(&mut self, id: u32) -> Option<usize> {
        if let Some(i) = self.inputs.iter().position(|a| a.id == id) {
            return Some(i);
        }
        if self.inputs.len() >= 8 {
            return None;
        }
        let var = scalar(self.locals, id, F64)?;
        self.inputs.push(Input {
            id,
            var,
            literal: false,
            written: false,
        });
        Some(self.inputs.len() - 1)
    }

    // Seed expressions may also read a guarded shared F64 slice. The
    // packed loop itself only uses total operations on SSA values.
    fn check(&mut self, expr: &Expr, seed: bool, depth: u8) -> Option<()> {
        self.cost += 1;
        if depth == 0 || self.cost > 64 || expr.ty != Ty::F64 {
            return None;
        }
        match &expr.kind {
            Logical::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {
                if seed {
                    scalar(self.locals, p.root, F64)?;
                    // An earlier seed is rebuilt from its own inputs.
                    if !self.inputs.iter().any(|a| a.id == p.root) {
                        self.dependencies.push(p.root);
                    }
                } else {
                    self.input(p.root)?;
                }
            }
            Logical::SliceIndex(slice, at, _) if seed && unroll::variable(at)? == self.item => {
                let (root, len) = shared_slice(self.locals, slice)?;
                if !self.lengths.contains(&len) {
                    self.dependencies.push(root);
                    self.lengths.push(len);
                }
                // Include the original checked load in the growth bound.
                self.cost += 5;
                if self.cost > 64 {
                    return None;
                }
            }
            Logical::Float(Float::FromU64, args) if seed => {
                let v = unroll::variable(&args[0])?;
                scalar(self.locals, v, I64)?;
                self.dependencies.push(v);
            }
            Logical::Float(Float::Add | Float::Sub | Float::Mul | Float::Div, args) => {
                for a in args {
                    self.check(a, seed, depth - 1)?;
                }
            }
            _ => {
                literal(expr)?;
            }
        }
        Some(())
    }
}

// A scalar SSA local is never changed through an escaped address.
// Exclude even a read of a captured local in the suffix so an exchange,
// rebind, match binding or call operand cannot invalidate the prediction.
struct Suffix {
    protected: Vec<u32>,
    touched: bool,
}

impl Visit for Suffix {
    fn root(&mut self, p: &Place) {
        self.touched |= self.protected.contains(&p.root);
    }

    fn statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Set(id, _) => self.touched |= self.protected.contains(id),
            Stmt::Match { arms, .. } => {
                self.touched |= arms
                    .iter()
                    .filter_map(|arm| arm.binding)
                    .any(|id| self.protected.contains(&id));
            }
            _ => {}
        }
    }

    fn call(&mut self, call: &InstanceCall, _: bool) {
        for arg in &call.args {
            self.expr(arg);
        }
    }
}

fn plan<'a>(locals: &[Local], test: &Expr, statements: &'a [Stmt], save: bool) -> Option<Plan<'a>> {
    let (idx, end) = unroll::ascending(test, true)?;
    let id = unroll::variable(idx)?;
    let [Stmt::Set(x, init), step, ..] = statements else {
        return None;
    };
    if *x == id || unroll::variable(init)? != id || unroll::increment(step, true)? != id {
        return None;
    }
    let at = statements
        .iter()
        .take(12)
        .position(|s| matches!(s, Stmt::While(..)))?;
    let (prefix, rest) = statements.split_at(at);
    let [Stmt::While(condition, body, _), suffix @ ..] = rest else {
        return None;
    };
    let [_, _, seeds @ .., Stmt::Set(counter, zero)] = prefix else {
        return None;
    };
    if !matches!(zero.kind, Logical::U64(0)) || *counter == id || *counter == *x {
        return None;
    }
    let Logical::Binary(_, Binary::And, counted, predicate) = &condition.kind else {
        return None;
    };
    let (i, limit) = unroll::ascending(counted, true)?;
    let Logical::U64(bound) = limit.kind else {
        return None;
    };
    let Logical::Float(op, args) = &predicate.kind else {
        return None;
    };
    let cc = match op {
        Float::Lt => FloatCC::LessThan,
        Float::Le => FloatCC::LessThanOrEqual,
        Float::Gt => FloatCC::GreaterThan,
        Float::Ge => FloatCC::GreaterThanOrEqual,
        _ => return None,
    };
    let (bump, updates) = body.split_last()?;
    if !(2..=8).contains(&updates.len())
        || bound < 16
        || unroll::variable(i)? != *counter
        || unroll::increment(bump, true)? != *counter
    {
        return None;
    }
    let mut p = Operands {
        inputs: vec![],
        dependencies: vec![],
        item: *x,
        lengths: vec![],
        locals,
        cost: 0,
    };
    for seed in seeds {
        let Stmt::Set(id, expr) = seed else {
            return None;
        };
        p.check(expr, true, 10)?;
        if p.inputs.iter().any(|input| input.id == *id) {
            return None;
        }
        let k = p.input(*id)?;
        p.inputs[k].literal = literal(expr).is_some();
    }
    for a in args {
        p.check(a, false, 10)?;
    }
    for s in updates {
        let Stmt::StorePlace(_, target, None, e) = s else {
            return None;
        };
        if target.pointer || !target.projections.is_empty() {
            return None;
        }
        let k = p.input(target.root)?;
        if k >= seeds.len() {
            return None;
        }
        p.inputs[k].written = true;
        p.check(e, false, 10)?;
    }
    // The item is assigned from the outer counter before each checked
    // step. Require a pure outer test, no later writes to the counter,
    // and no seed that depends on a stale value of this or another seed.
    let stable = save
        && (matches!(end.kind, Logical::U64(_))
            || unroll::variable(end).is_some()
            || matches!(&end.kind, Logical::SliceLen(slice) if shared_slice(locals, slice).is_some()))
        && p.inputs[..seeds.len()].iter().any(|v| !v.literal)
        && !p.dependencies.iter().any(|v| {
            *v == id || *v == *counter || p.inputs[..seeds.len()].iter().any(|a| a.id == *v)
        })
        && {
            p.dependencies.retain(|v| *v != *x);
            p.dependencies
                .extend(p.inputs[seeds.len()..].iter().map(|v| v.id));
            p.dependencies.push(id);
            let mut proof = Suffix {
                protected: p.dependencies,
                touched: false,
            };
            proof.block(suffix);
            !proof.touched
        };
    Some(Plan {
        stable,
        inputs: p.inputs,
        lengths: p.lengths,
        item: scalar(locals, *x, I64)?,
        next: scalar(locals, id, I64)?,
        count: scalar(locals, *counter, I64)?,
        bound,
        cc,
        test: args,
        prefix,
        condition,
        body,
        suffix,
        cost: p.cost,
    })
}

// Two independent vector chains hide the latency of dependent multiplies.
// Limit state and growth before allocating new variables or editing the CFG.
const WIDTH: usize = 4;

struct Slot {
    output: Option<[Variable; WIDTH - 1]>,
    expected: Option<[Variable; WIDTH - 1]>,
}

impl Body<'_, '_> {
    fn packed_value(&mut self, e: &Expr, p: &Plan, slots: &[Variable]) -> Value {
        if let Logical::ReadPlace(x) = &e.kind {
            let k = p.inputs.iter().position(|arg| arg.id == x.root).unwrap();
            return self.fb.use_var(slots[k]);
        }
        if let Some(bits) = literal(e) {
            let x = self.fb.ins().f64const(Ieee64::with_bits(bits));
            return self.fb.ins().splat(F64X2, x);
        }
        let Logical::Float(op, args) = &e.kind else {
            unreachable!()
        };
        let a = self.packed_value(&args[0], p, slots);
        let b = self.packed_value(&args[1], p, slots);
        match op {
            Float::Add => self.fb.ins().fadd(a, b),
            Float::Sub => self.fb.ins().fsub(a, b),
            Float::Mul => self.float_product(args, a, b),
            Float::Div => self.fb.ins().fdiv(a, b),
            _ => unreachable!(),
        }
    }

    pub(super) fn recurrence_batch(&mut self, test: &Expr, statements: &[Stmt]) -> Result<bool> {
        if !self.pairs.recurrences
            || self.pairs.limit.saturating_sub(self.pairs.visits) < 64
            || self.loops.available.saturating_sub(self.loops.growth) < 96
            || !matches!(statements, [Stmt::Set(..), Stmt::StorePlace(..), Stmt::Set(_, e), ..] if e.ty == Ty::F64)
            || !statements.iter().take(12).any(|s| matches!(s, Stmt::While(t, ..) if matches!(t.kind, Logical::Binary(_, Binary::And, ..))))
        {
            return Ok(false);
        }
        let start = self.loops.measure.then(std::time::Instant::now);
        let outcome = self.try_recurrence(test, statements);
        if let Some(t) = start {
            self.pairs.elapsed += t.elapsed().as_nanos();
        }
        outcome
    }

    fn try_recurrence(&mut self, test: &Expr, statements: &[Stmt]) -> Result<bool> {
        self.pairs.visits += 64;
        let save =
            self.pairs.saved_seeds && self.pairs.limit.saturating_sub(self.pairs.visits) >= 64;
        let Some(p) = plan(&self.locals, test, statements, save) else {
            return Ok(false);
        };
        if save {
            self.pairs.visits += 64;
        }
        if self.pairs.recurrence_masks
            && p.stable
            && self.pairs.limit.saturating_sub(self.pairs.visits) >= 64
        {
            self.pairs.visits += 64;
            if let Some(found) = mask::observe(&p, self.statements)
                && found.cost <= self.loops.available - self.loops.growth
            {
                self.loops.available -= found.cost;
                self.pairs.growth += found.cost;
                self.pairs.packed += 1;
                if self.loops.measure {
                    self.pairs.record(format_args!(
                        "f64x2:recurrence({})+saved-seeds{}+mask({})",
                        p.inputs.len(),
                        if p.lengths.is_empty() { "" } else { "+indexed" },
                        found.width
                    ));
                }
                self.emit_recurrence_mask(test, &p, found)?;
                return Ok(true);
            }
        }
        // Charge seed evaluation, input keys, saved states and both copies
        // of the inner arithmetic against the shared expansion allowance.
        let cost = 42 + 16 * p.inputs.len() + 3 * p.cost + 6 * p.lengths.len();
        if cost > self.loops.available - self.loops.growth {
            return Ok(false);
        }
        self.loops.available -= cost;
        self.pairs.growth += cost;
        self.pairs.packed += 1;
        if self.loops.measure {
            self.pairs.record(format_args!(
                "f64x2:recurrence({}){}{}",
                p.inputs.len(),
                if p.stable { "+saved-seeds" } else { "" },
                if p.lengths.is_empty() { "" } else { "+indexed" }
            ));
        }
        self.emit_recurrence_batch(test, &p)?;
        Ok(true)
    }

    fn recurrence_seeds(&mut self, p: &Plan) -> Result<Vec<Value>> {
        self.block(&p.prefix[2..], None)?;
        Ok(p.inputs
            .iter()
            .map(|arg| self.fb.use_var(arg.var))
            .collect())
    }

    fn recurrence_vectors(&mut self, p: &Plan, width: usize) -> Vec<Vec<Variable>> {
        (0..width / 2)
            .map(|_| {
                p.inputs
                    .iter()
                    .map(|_| self.fb.declare_var(F64X2))
                    .collect()
            })
            .collect()
    }

    fn guard_predictions(&mut self, p: &Plan, item: Value, width: usize, tail: super::Block) {
        // The actual lane has already evaluated all its checks in order.
        // Prove the *whole* predicted window separately for every view,
        // even for reads proved in the original loop. Do not add WIDTH
        // to an untrusted index. On a short view resume the actual lane
        // with its real seeds and discard any stale predictions.
        for &word in &p.lengths {
            let len = self.fb.use_var(self.words[word]);
            let inside = self.fb.ins().icmp(IntCC::UnsignedLessThan, item, len);
            let room = self.fb.ins().isub(len, item);
            let full =
                self.fb
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, room, width as i64);
            let safe = self.fb.ins().band(inside, full);
            let ready = self.fb.create_block();
            self.fb.ins().brif(safe, ready, &[], tail, &[]);
            self.switch_to(ready);
        }
    }

    fn pack_predictions(
        &mut self,
        p: &Plan,
        current: Vec<Value>,
        item: Value,
        next: Value,
        vectors: &[Vec<Variable>],
        slots: &[Slot],
    ) -> Result<()> {
        let mut seeds = vec![current];
        for lane in 1..vectors.len() * 2 {
            let next = self.fb.ins().iadd_imm_s(next, (lane - 1) as i64);
            self.fb.def_var(p.item, next);
            self.block(&p.prefix[2..p.prefix.len() - 1], None)?;
            let mut values = Vec::new();
            for (k, arg) in p.inputs.iter().enumerate() {
                let v = self.fb.use_var(arg.var);
                values.push(v);
                if let Some(keys) = slots.get(k).and_then(|slot| slot.expected) {
                    let bits = self.bitcast_to(v, I64);
                    self.fb.def_var(keys[lane - 1], bits);
                }
                self.fb.def_var(arg.var, seeds[0][k]);
            }
            seeds.push(values);
        }
        self.fb.def_var(p.item, item);
        for (vars, input) in vectors.iter().zip(seeds.chunks_exact(2)) {
            for (k, &var) in vars.iter().enumerate() {
                let x = self.fb.ins().splat(F64X2, input[0][k]);
                let both = self.fb.ins().insertlane(x, input[1][k], 1);
                self.fb.def_var(var, both);
            }
        }
        Ok(())
    }

    fn advance_recurrence(&mut self, p: &Plan, vectors: &[Vec<Variable>]) {
        for vars in vectors {
            for s in &p.body[..p.body.len() - 1] {
                let Stmt::StorePlace(_, target, _, e) = s else {
                    unreachable!()
                };
                let k = p.inputs.iter().position(|x| x.id == target.root).unwrap();
                let v = self.packed_value(e, p, vars);
                self.fb.def_var(vars[k], v);
            }
        }
    }

    fn emit_recurrence_batch(&mut self, test: &Expr, p: &Plan) -> Result<()> {
        let zero = self.constant(0);
        let z = self.fb.ins().f64const(Ieee64::with_bits(0));
        let saved = self.fb.declare_var(I64);
        self.fb.def_var(saved, zero);
        let left = self.fb.declare_var(I64);
        self.fb.def_var(left, zero);
        let mut slots = vec![];
        for (k, arg) in p.inputs.iter().enumerate() {
            let mut init = |ty, value| {
                std::array::from_fn(|_| {
                    let v = self.fb.declare_var(ty);
                    self.fb.def_var(v, value);
                    v
                })
            };
            slots.push(Slot {
                // A reused lane bypasses initialization. Restore the
                // unchanged seeds too, for the scalar tail and suffix.
                output: (arg.written || p.stable && k < p.prefix.len() - 3).then(|| init(F64, z)),
                expected: (!arg.literal && !p.stable).then(|| init(I64, zero)),
            });
        }
        let vectors = self.recurrence_vectors(p, WIDTH);
        let [head, run, exit, hit, pair, check, advance, stop, tail] =
            std::array::from_fn(|_| self.fb.create_block());
        self.fb.ins().jump(head, &[]);
        self.switch_to(head);
        self.branch(test, run, exit)?;
        self.switch_to(run);
        self.block(&p.prefix[..2], None)?;
        let current = if p.stable {
            None
        } else {
            Some(self.recurrence_seeds(p)?)
        };
        // Reusing a computed state requires exact equality of all seeds
        // and captured operands. Literals already agree by construction.
        let previous = self.fb.use_var(saved);
        let remaining = self.fb.use_var(left);
        let mut reuse = self.fb.ins().icmp_imm_s(IntCC::NotEqual, remaining, 0);
        for (&actual, slot) in current.iter().flatten().zip(&slots) {
            if let Some(v) = slot.expected {
                let bits = self.bitcast_to(actual, I64);
                let want = self.fb.use_var(v[0]);
                let same = self.fb.ins().icmp(IntCC::Equal, bits, want);
                reuse = self.fb.ins().band(reuse, same);
            }
        }
        self.fb.ins().brif(reuse, hit, &[], pair, &[]);
        self.switch_to(hit);
        // Shift out just one result. The real suffix still runs once.
        self.fb.def_var(p.count, previous);
        let after = self.fb.ins().iadd_imm_s(remaining, -1);
        self.fb.def_var(left, after);
        for (arg, slot) in p.inputs.iter().zip(&slots) {
            if let Some(out) = slot.output {
                let second = self.fb.use_var(out[0]);
                self.fb.def_var(arg.var, second);
            }
            for vars in [slot.output, slot.expected].into_iter().flatten() {
                for pair in vars.windows(2) {
                    let value = self.fb.use_var(pair[1]);
                    self.fb.def_var(pair[0], value);
                }
            }
        }
        self.fb.ins().jump(tail, &[]);

        // Predict just the total scalar seeds. Nothing in the suffix
        // (including break, writes and cleanup) is duplicated or moved.
        self.switch_to(pair);
        let current = match current {
            Some(v) => v,
            None => self.recurrence_seeds(p)?,
        };
        let item = self.fb.use_var(p.item);
        let next = self.fb.use_var(p.next);
        if !p.lengths.is_empty() {
            self.fb.def_var(left, zero);
            self.guard_predictions(p, item, WIDTH, tail);
        }
        self.pack_predictions(p, current, item, next, &vectors, &slots)?;
        self.fb.ins().jump(check, &[]);
        self.switch_to(check);
        let i = self.fb.use_var(p.count);
        let more = self
            .fb
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThan, i, p.bound as i64);
        // No iteration can run past its first false predicate. The common
        // bound also proves that incrementing the counter is total.
        let mut active = None;
        for vars in &vectors {
            let a = self.packed_value(&p.test[0], p, vars);
            let b = self.packed_value(&p.test[1], p, vars);
            let hit = self.fb.ins().fcmp(p.cc, a, b);
            active = Some(match active {
                None => hit,
                Some(mask) => self.fb.ins().band(mask, hit),
            });
        }
        let all = self.fb.ins().vall_true(active.unwrap());
        let proceed = self.fb.ins().band(more, all);
        self.fb.ins().brif(proceed, advance, &[], stop, &[]);
        self.switch_to(advance);
        self.advance_recurrence(p, &vectors);
        let incremented = self.fb.ins().iadd_imm_s(i, 1);
        self.fb.def_var(p.count, incremented);
        self.fb.ins().jump(check, &[]);
        self.switch_to(stop);
        self.fb.def_var(saved, i);
        let n = self.constant((WIDTH - 1) as u64);
        self.fb.def_var(left, n);
        for (k, (arg, slot)) in p.inputs.iter().zip(&slots).enumerate() {
            if let Some(out) = slot.output {
                for lane in 0..WIDTH {
                    let both = self.fb.use_var(vectors[lane / 2][k]);
                    let v = self.fb.ins().extractlane(both, (lane % 2) as u8);
                    self.fb
                        .def_var(if lane == 0 { arg.var } else { out[lane - 1] }, v);
                }
            }
        }
        self.fb.ins().jump(tail, &[]);
        // Resume at the first unexecuted iteration in this lane.
        self.switch_to(tail);
        self.scalar_loop(p.condition, p.body)?;
        if self.block(p.suffix, Some((head, exit)))? {
            self.fb.ins().jump(head, &[]);
        }
        self.switch_to(exit);
        Ok(())
    }
}
