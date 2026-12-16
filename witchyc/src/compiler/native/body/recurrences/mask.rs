//! Some iterations only classify an item by whether a floating-point
//! predicate held through the last step. Carry that fact per lane. A
//! failed lane can never rejoin, even if its unused arithmetic produces
//! a value that would pass the test again.
use super::*;
use cranelift_codegen::ir::types::{I8, I16X8, I32X4};

pub(super) struct Observation {
    at: usize,
    pub width: usize,
    pub cost: usize,
}

// The left operand tree already passed the depth, type and purity
// checks in Operands. Demand the same leaves, operand order and FP ops.
fn same(x: &Expr, y: &Expr) -> bool {
    if x.ty != y.ty {
        return false;
    }
    match (&x.kind, &y.kind) {
        (Logical::ReadPlace(a), Logical::ReadPlace(b)) => {
            a.root == b.root && !b.pointer && b.projections.is_empty()
        }
        (Logical::Float(Float::FromBits, _), _) => literal(x) == literal(y),
        (Logical::Float(a, xs), Logical::Float(b, ys)) => {
            a == b && xs.len() == ys.len() && xs.iter().zip(ys).all(|(u, v)| same(u, v))
        }
        _ => false,
    }
}

struct Uses {
    locals: Vec<u32>,
    count: usize,
}

impl Visit for Uses {
    fn root(&mut self, place: &Place) {
        self.count += usize::from(self.locals.contains(&place.root));
    }

    fn call(&mut self, c: &InstanceCall, _: bool) {
        for arg in &c.args {
            self.expr(arg);
        }
    }

    fn statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Set(id, _) => self.count += usize::from(self.locals.contains(id)),
            Stmt::Match { arms, .. } => {
                for id in arms.iter().filter_map(|a| a.binding) {
                    self.count += usize::from(self.locals.contains(&id));
                }
            }
            _ => {}
        }
    }
}

pub(super) fn observe(p: &Plan, function: &[Stmt]) -> Option<Observation> {
    // Keep speculative work bounded on early exits, and leave register
    // room for both the live masks and the carried variables.
    if p.bound > 256 || p.inputs.len() > 6 {
        return None;
    }
    let Logical::Binary(_, _, _, pred) = &p.condition.kind else {
        return None;
    };
    let (at, test) = p.suffix.iter().enumerate().find_map(|(i, s)| match s {
        Stmt::If(t, ..) if same(pred, t) => Some((i, t)),
        _ => None,
    })?;
    // All references to seed and iteration locals must be accounted for
    // in the initializers, the loop or the one observed predicate. In
    // particular no later code can read the iteration count or final
    // state. Saved-seed eligibility protects the other operands.
    let mut uses = Uses {
        locals: vec![],
        count: 0,
    };
    for stmt in &p.prefix[2..] {
        let Stmt::Set(id, _) = stmt else { return None };
        uses.locals.push(*id);
    }
    uses.block(p.prefix);
    uses.expr(p.condition);
    uses.block(p.body);
    uses.expr(test);
    let accounted = uses.count;
    uses.count = 0;
    uses.block(function);
    if accounted != uses.count {
        return None;
    }
    let width = if cfg!(target_arch = "aarch64") { 8 } else { 4 };
    let cost = 40 + width / 2 * (p.cost + 2 * p.inputs.len() + 4) + 6 * p.lengths.len();
    Some(Observation { at, width, cost })
}

impl Body<'_, '_> {
    pub(super) fn emit_recurrence_mask(
        &mut self,
        test: &Expr,
        p: &Plan,
        obs: Observation,
    ) -> Result<()> {
        let Stmt::If(condition, yes, no) = &p.suffix[obs.at] else {
            unreachable!()
        };
        let [head, run, exit, batch, check, advance, stop, consume] =
            std::array::from_fn(|_| self.fb.create_block());
        let pending = self.fb.declare_var(I64);
        // One sentinel above the last result distinguishes an empty queue
        // from any number of remaining false results.
        let empty = self.constant(1);
        self.fb.def_var(pending, empty);
        self.fb.ins().jump(head, &[]);
        self.switch_to(head);
        self.branch(test, run, exit)?;
        self.switch_to(run);
        self.block(&p.prefix[..2], None)?;
        let bits = self.fb.use_var(pending);
        let ready = self.fb.ins().icmp_imm_s(IntCC::NotEqual, bits, 1);
        self.fb.ins().brif(ready, consume, &[], batch, &[]);
        self.switch_to(batch);
        let current = self.recurrence_seeds(p)?;
        let item = self.fb.use_var(p.item);
        let next = self.fb.use_var(p.next);
        let tail = if p.lengths.is_empty() {
            None
        } else {
            let tail = self.fb.create_block();
            self.guard_predictions(p, item, obs.width, tail);
            Some(tail)
        };
        let vectors = self.recurrence_vectors(p, obs.width);
        self.pack_predictions(p, current, item, next, &vectors, &[])?;
        let lane_type = if obs.width == 8 { I16X8 } else { I32X4 };
        let ones = self.fb.ins().iconst(lane_type.lane_type(), -1);
        let full = self.fb.ins().splat(lane_type, ones);
        let live = self.fb.declare_var(lane_type);
        self.fb.def_var(live, full);
        self.fb.ins().jump(check, &[]);
        self.switch_to(check);
        let i = self.fb.use_var(p.count);
        let more = self
            .fb
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThan, i, p.bound as i64);
        let mut flags = Vec::with_capacity(vectors.len());
        for vars in &vectors {
            let a = self.packed_value(&p.test[0], p, vars);
            let b = self.packed_value(&p.test[1], p, vars);
            flags.push(self.fb.ins().fcmp(p.cc, a, b));
        }
        let holds = super::super::scan::comparison_mask(&mut self.fb.cursor(), &mut flags, lane_type);
        let prior = self.fb.use_var(live);
        let mask = self.fb.ins().band(prior, holds);
        self.fb.def_var(live, mask);
        // Evaluate one last predicate at the limit. That is precisely the
        // suffix test for lanes that never left early, including NaNs.
        let check_bound = self.fb.create_block();
        let some = self.fb.ins().vany_true(mask);
        self.fb.ins().brif(some, check_bound, &[], stop, &[]);
        self.switch_to(check_bound);
        self.fb.ins().brif(more, advance, &[], stop, &[]);
        self.switch_to(advance);
        self.advance_recurrence(p, &vectors);
        let incremented = self.fb.ins().iadd_imm_s(i, 1);
        self.fb.def_var(p.count, incremented);
        self.fb.ins().jump(check, &[]);
        self.switch_to(stop);
        let sentinel = self.constant(1 << obs.width);
        let flags = self.fb.ins().vhigh_bits(I8, mask);
        let bits = self.fb.ins().uextend(I64, flags);
        let bits = self.fb.ins().bor(sentinel, bits);
        self.fb.def_var(pending, bits);
        self.fb.ins().jump(consume, &[]);
        if let Some(tail) = tail {
            self.switch_to(tail);
            self.scalar_loop(p.condition, p.body)?;
            let bit = self.one(condition)?;
            let bits = self.fb.ins().bor_imm_s(bit, 2);
            self.fb.def_var(pending, bits);
            self.fb.ins().jump(consume, &[]);
        }
        // Issue the real suffix for exactly one item. Even a break, a
        // failing store or a return in an arm retains its original order.
        self.switch_to(consume);
        let bits = self.fb.use_var(pending);
        let pass = self.fb.ins().band_imm_s(bits, 1);
        let rest = self.fb.ins().ushr_imm_s(bits, 1);
        self.fb.def_var(pending, rest);
        let outer = Some((head, exit));
        if self.block(&p.suffix[..obs.at], outer)?
            && self.conditional(condition, Some(pass), yes, no, outer)?
            && self.block(&p.suffix[obs.at + 1..], outer)?
        {
            self.fb.ins().jump(head, &[]);
        }
        self.switch_to(exit);
        Ok(())
    }
}
