//! All terms are nonnegative and total. For unsigned addition, a bound
//! on the mathematical sum also bounds every intermediate partial sum.
use super::*;

impl Plan {
    pub(super) fn term_bound(&self) -> u64 {
        let mut bounds = [u64::MAX; LIMIT];
        for (i, &node) in self.nodes.iter().enumerate() {
            bounds[i] = match node {
                Node::Constant(n) => n,
                Node::Widen32(_) => u64::from(u32::MAX),
                Node::Combine(Op::Bits(Bits::And), x, y) => bounds[x].min(bounds[y]),
                Node::Combine(Op::Bits(Bits::Xor | Bits::Or), x, y) => {
                    let n = bounds[x].max(bounds[y]);
                    u64::MAX.checked_shr(n.leading_zeros()).unwrap_or(0)
                }
                Node::Combine(Op::Bits(Bits::WrapAdd), x, y) => bounds[x].saturating_add(bounds[y]),
                _ => u64::MAX,
            }
        }
        bounds[self.result]
    }

    pub(super) fn needs_carry(&self) -> bool {
        self.sum_bound
            .is_some_and(|bound| bound > u64::from(u32::MAX))
    }

    pub(super) fn guard_sum(
        &self,
        b: &mut Body<'_, '_>,
        start: Value,
        end: Value,
        safe: &mut Value,
    ) -> Option<Variable> {
        let bound = self.sum_bound?;
        if self.needs_carry() {
            // Only a read-only fold can replay. Preserve all lane
            // overflows, including those followed by another wrap.
            let zero = b.constant(0);
            let initial = b.fb.ins().splat(I64X2, zero);
            let flag = b.fb.declare_var(I64X2);
            b.fb.def_var(flag, initial);
            return Some(flag);
        }
        if bound != 0 {
            let n = b.fb.ins().isub(end, start);
            let limit = b.constant(u64::MAX / bound);
            let fits = b.fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, n, limit);
            let x = b.constant(bound);
            let product = b.fb.ins().imul(n, x);
            let (id, _) = self.reduce?;
            let seed = b.fb.use_var(var(b, id));
            let (_, carry) = b.fb.ins().uadd_overflow(product, seed);
            let room = b.fb.ins().icmp_imm_s(IntCC::Equal, carry, 0);
            let enough = b.fb.ins().band(fits, room);
            *safe = b.fb.ins().band(*safe, enough);
        }
        None
    }
}
