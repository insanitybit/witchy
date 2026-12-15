//! Find small sets of *existing* premises for common bounds on natural numbers.
//! This pass can only discard hypotheses. It never adds facts or discharges a
//! site. Lean checks the unchanged conclusion, with fewer assumptions. On an
//! unfamiliar expression or if a search runs out of work, keep the old context.
use super::{Math, Prop};
use std::collections::BTreeSet;

// None names zero. An edge states a + gap <= b over mathematical integers.
// The mask names whole original hypotheses, including enclosing conjunctions.
type Name = Option<u32>;
type Mask = u64;
// One fact or definition can contribute a pair of directed edges. Stop
// before starting it when either direction might exceed the bound.
const MAX_EDGES: usize = 96;
#[derive(Clone, Copy)]
struct Edge { a: Name, b: Name, gap: i128, mask: Mask }

struct Bounds<'a> {
    signed: &'a BTreeSet<u32>,
    edges: Vec<Edge>,
    fuel: usize,
}

impl Bounds<'_> {
    // One binding and a literal displacement. The small, fixed depth of
    // addition and path search keeps gap sums far inside i128.
    fn term(&self, x: &Math) -> Option<(Name, i128)> {
        let atom = |value: &Math| match value {
            Math::Binding(i) if !self.signed.contains(i) => Some((Some(*i), 0)),
            Math::Literal(n) => Some((None, i128::from(*n))),
            _ => None,
        };
        if let Math::Add(a, b) = x {
            let (i, m) = atom(a)?;
            let (j, n) = atom(b)?;
            if i.is_some() && j.is_some() { return None; }
            Some((i.or(j), m + n))
        } else {
            atom(x)
        }
    }

    fn add(&mut self, left: &Math, right: &Math, strict: bool, mask: Mask) {
        let Some((a, lower)) = self.term(left) else { return };
        if let Some((b, upper)) = self.term(right) {
            self.edges.push(Edge { a, b, gap: lower - upper + i128::from(strict), mask });
        } else if let Math::Sub(end, start) = right
            && let (Some((b, n)), Some((i, m))) = (self.term(end), self.term(start))
            && a.is_none() && (lower > 0 || strict) {
            // A *positive* lower bound on a truncated difference proves the
            // corresponding separation. Zero gives no ordering of its operands.
            self.edges.push(Edge { a: i, b, gap: lower + m - n + i128::from(strict), mask });
        }
    }

    fn fact(&mut self, p: &Prop, mask: Mask, negated: bool, depth: u8) {
        if depth == 0 || self.edges.len() + 2 > MAX_EDGES { return; }
        match p {
            Prop::Not(inner) => self.fact(inner, mask, !negated, depth - 1),
            Prop::Binary(op, a, b) if matches!((*op, negated), ("∧", false) | ("∨", true)) => {
                self.fact(a, mask, negated, depth - 1);
                self.fact(b, mask, negated, depth - 1);
            }
            Prop::Compare(op, a, zero @ Math::Literal(0)) | Prop::Compare(op, zero @ Math::Literal(0), a)
                if matches!((*op, negated), ("≠", false) | ("=", true)) => {
                // A nonzero natural is strictly positive. Signed terms are
                // outside this graph, including the arguments to a difference.
                self.add(zero, a, true, mask);
            }
            Prop::Compare("=", a, b) if !negated => {
                self.add(a, b, false, mask);
                self.add(b, a, false, mask);
            }
            Prop::Compare("<", a, b) | Prop::Compare(">", b, a) => {
                if negated { self.add(b, a, false, mask); } else { self.add(a, b, true, mask); }
            }
            Prop::Compare("≤", a, b) | Prop::Compare("≥", b, a) => {
                if negated { self.add(b, a, true, mask); } else { self.add(a, b, false, mask); }
            }
            _ => {}
        }
    }

    // Prefer the direct witness, then try short chains. Zero is a lower
    // bound for every natural, including the source of a positive edge.
    fn path(&mut self, a: Name, b: Name, gap: i128, depth: u8) -> Option<Mask> {
        if (a == b || a.is_none()) && gap <= 0 { return Some(0); }
        self.fuel = self.fuel.checked_sub(self.edges.len())?;
        for e in &self.edges {
            if (e.a == a || a.is_none()) && e.b == b && e.gap >= gap { return Some(e.mask); }
        }
        if depth > 1 {
            self.fuel = self.fuel.checked_sub(self.edges.len())?;
            for i in 0..self.edges.len() {
                let e = self.edges[i];
                if e.a == a && e.b != a && e.b != b
                    && let Some(rest) = self.path(e.b, b, gap - e.gap, depth - 1) {
                    return Some(e.mask | rest);
                }
            }
        }
        None
    }

    // A small arithmetic tree whose leaves have literal upper bounds.
    // Never expand a binding recursively. Carry the support of each leaf.
    fn upper(&mut self, x: &Math, depth: u8) -> Option<(i128, Mask)> {
        if depth == 0 { return None; }
        match x {
            Math::Literal(n) => Some((i128::from(*n), 0)),
            Math::Binding(id) if !self.signed.contains(id) => {
                self.fuel = self.fuel.checked_sub(self.edges.len())?;
                let e = self.edges.iter().filter(|e| e.a == Some(*id) && e.b.is_none() && e.gap <= 0)
                    .max_by_key(|e| e.gap)?;
                Some((-e.gap, e.mask))
            }
            Math::Add(a, b) => {
                let (x, left) = self.upper(a, depth - 1)?;
                let (y, right) = self.upper(b, depth - 1)?;
                Some((x + y, left | right))
            }
            Math::Div(a, b) => {
                let Math::Literal(d @ 1..) = **b else { return None };
                let (n, proof) = self.upper(a, depth - 1)?;
                Some((n / i128::from(d), proof))
            }
            _ => None,
        }
    }

    // Track a bound across a binding. For a named difference (left =
    // end - start), ordering the endpoints requires a positive lower
    // bound on the difference or an independent order.
    fn definition(&mut self, p: &Prop, mask: Mask) {
        if let Prop::Compare("=", Math::Binding(id), sum @ Math::Add(_, _)) = p
            && !self.signed.contains(id) && self.term(sum).is_none()
            && let Some((hi, support)) = self.upper(sum, 4)
            && hi < i128::from(u64::MAX) {
            self.edges.push(Edge { a: Some(*id), b: None, gap: -hi, mask: mask | support });
            return;
        }
        let Prop::Compare("=", id @ Math::Binding(_), Math::Sub(end, start)) = p else { return };
        let (Some((v, _)), Some((b, n)), Some((a, m))) =
            (self.term(id), self.term(end), self.term(start)) else { return };
        if a == b {
            self.edges.push(Edge { a: None, b: v, gap: (n - m).max(0), mask });
        } else if a.is_none() && let Some(order) = self.path(a, b, m - n, 1) {
            self.edges.push(Edge { a: b, b: v, gap: n - m, mask });
            self.edges.push(Edge { a: v, b, gap: m - n, mask: mask | order });
        } else if let Some(lower) = self.edges.iter().filter(|e| e.b == v && e.gap > 0).max_by_key(|e| e.gap) {
            self.edges.push(Edge { a, b, gap: lower.gap + m - n, mask: mask | lower.mask });
        }
    }

    fn compare(&mut self, left: &Math, right: &Math, strict: bool) -> Option<Mask> {
        let delta = i128::from(strict);
        if let Some((a, lo)) = self.term(left) {
            if let Some((b, hi)) = self.term(right) {
                return self.path(a, b, lo - hi + delta, 3);
            }
            if let Math::Sub(end, start) = right {
                let (b, n) = self.term(end)?;
                let (i, m) = self.term(start)?;
                if i.is_none() || a.is_none() {
                    return self.path(a.or(i), b, lo + m - n + delta, 3);
                }
            }
            if let Math::Add(x, y) = right {
                let (i, m) = self.term(x)?;
                let (j, n) = self.term(y)?;
                let gap = lo + delta - m - n;
                return self.path(a, i, gap, 2).or_else(|| self.path(a, j, gap, 2));
            }
        }
        if let Math::Literal(limit) = right
            && let Some((hi, via)) = self.upper(left, 4) && hi + delta <= i128::from(*limit) {
            return Some(via);
        }
        // One summand has a literal upper bound, e.g. a lane in a block.
        if let Math::Add(x, y) = left {
            let (b, hi) = self.term(right)?;
            for (position, extent) in [(x, y), (y, x)] {
                if let Some((a, lo)) = self.term(position)
                    && let Some((n, support)) = self.upper(extent, 3)
                    && let Some(via) = self.path(a, b, lo + n - hi + delta, 3) {
                    return Some(via | support);
                }
            }
        }
        None
    }

    // A guarded postcondition often describes an empty and a nonempty
    // case. If an equality with zero is impossible, use the other case.
    // Keep the *whole* disjunction and the evidence excluding this one.
    fn excluded(&mut self, p: &Prop, depth: u8) -> Option<Mask> {
        if depth == 0 { return None; }
        match p {
            Prop::Compare("=", x, zero @ Math::Literal(0))
            | Prop::Compare("=", zero @ Math::Literal(0), x) => self.compare(zero, x, true),
            Prop::Binary("∧", a, b) => self.excluded(a, depth - 1).or_else(|| self.excluded(b, depth - 1)),
            _ => None,
        }
    }

    fn support(&mut self, p: &Prop, depth: u8) -> Option<Mask> {
        if depth == 0 { return None; }
        match p {
            Prop::Compare("≤", a, b) | Prop::Compare("≥", b, a) => self.compare(a, b, false),
            Prop::Compare("<", a, b) | Prop::Compare(">", b, a) => self.compare(a, b, true),
            Prop::Compare("=", a, b) if a == b => Some(0),
            Prop::Compare("=", a, b) => Some(self.compare(a, b, false)? | self.compare(b, a, false)?),
            Prop::Binary("∧", a, b) => Some(self.support(a, depth - 1)? | self.support(b, depth - 1)?),
            Prop::Binary("∨", a, b) => self.support(a, depth - 1).or_else(|| self.support(b, depth - 1)),
            _ => None
        }
    }
}

pub(super) fn select(goal: &Prop, facts: &[(&Prop, bool)], signed: &BTreeSet<u32>) -> Option<Mask> {
    // Very small contexts are already cheap. A single mask bounds both
    // the number of premises and the space to explain any inferred edge.
    if !(4..=Mask::BITS as usize).contains(&facts.len()) { return None; }
    let mut bounds = Bounds { signed, edges: Vec::with_capacity(facts.len()), fuel: 2048 };
    for (i, &(p, _)) in facts.iter().enumerate() {
        bounds.fact(p, 1 << i, false, 4);
    }
    for (i, &(p, _)) in facts.iter().enumerate() {
        if let Prop::Binary("∨", a, b) = p {
            for (excluded, kept) in [(a, b), (b, a)] {
                if let Some(evidence) = bounds.excluded(excluded, 4) {
                    bounds.fact(kept, (1 << i) | evidence, false, 6);
                    break;
                }
            }
        }
    }
    for (i, &(p, _)) in facts.iter().enumerate() {
        if bounds.edges.len() + 2 > MAX_EDGES { break; }
        bounds.definition(p, 1 << i);
    }
    bounds.support(goal, 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Math::{Add, Binding as Var, Div, Literal as Lit, Sub};
    use Prop::{Binary, Bool, Compare as C, Not};

    #[test]
    fn remaining_length_needs_its_definition_and_a_positive_lower_bound() {
        let remaining = C("=", Var(2), Sub(Var(1).into(), Var(0).into()));
        let end = C("≤", Var(1), Lit(u64::MAX));
        let guard = C("<", Var(0), Var(1));
        let goal = |n| C("≤", Add(Var(0).into(), Lit(n).into()), Lit(u64::MAX));
        let signed = BTreeSet::new();
        for width in [1, 2, 16, 64, u64::MAX] {
            let lo = Not(C("<", Var(2), Lit(width)).into());
            let facts = [(&end, false), (&remaining, false), (&Bool(true), false), (&lo, true)];
            assert_eq!(select(&goal(width), &facts, &signed), Some(0b1011));
            if let Some(n) = width.checked_add(1) {
                assert_eq!(select(&goal(n), &facts, &signed), None);
            }
            assert_eq!(select(&goal(width), &facts, &BTreeSet::from([2])), None);
        }
        // Nat subtraction saturates. For x > y the premise still holds.
        let zero = C("≥", Var(2), Lit(0));
        let mut facts = vec![(&Bool(true), false); 64];
        facts[1] = (&remaining, false);
        facts[63] = (&zero, true);
        assert_eq!(select(&C("≤", Var(0), Var(1)), &facts, &signed), None);
        facts[63] = (&guard, true);
        assert_eq!(select(&C("≤", Var(0), Var(1)), &facts, &signed), Some(1 << 63));
        facts.push((&end, false));
        assert_eq!(select(&goal(1), &facts, &signed), None);
    }

    #[test]
    fn literal_bounds_keep_the_whole_condition_and_reject_unknown_divisors() {
        let range = Not(Binary("∨", C("<", Var(0), Lit(1)).into(), C(">", Var(0), Lit(64)).into()).into());
        let next = C("=", Var(1), Add(Var(0).into(), Var(0).into()));
        let facts = [(&Bool(true), false), (&range, true), (&next, false), (&Bool(true), false)];
        let signed = BTreeSet::new();
        let goal = |divisor, limit| C("≤", Div(Var(1).into(), Lit(divisor).into()), Lit(limit));
        assert_eq!(select(&goal(8, 16), &facts, &signed), Some(6));
        assert_eq!(select(&goal(8, 15), &facts, &signed), None);
        assert_eq!(select(&goal(0, 16), &facts, &signed), None);
        assert_eq!(select(&goal(8, 16), &facts, &BTreeSet::from([0])), None);
        let fallback = C("≤", Div(Var(1).into(), Var(0).into()), Lit(128));
        assert_eq!(select(&fallback, &facts, &signed), None);
    }

    #[test]
    fn a_nonempty_branch_needs_the_witness_and_both_directions_of_equality() {
        let signed = BTreeSet::new();
        let alias = C("=", Var(0), Var(1));
        let absent = Binary("∧", C("=", Var(2), Lit(0)).into(), C("=", Var(1), Lit(0)).into());
        let present = Binary("∧", C(">", Var(2), Lit(0)).into(), C("=", Var(3), Var(1)).into());
        let goal = C("=", Var(0), Var(3));
        let unknown = C("≥", Var(0), Lit(0));
        for op in [C("≠", Var(0), Lit(0)), Not(C("=", Lit(0), Var(0)).into())] {
            for (a, b) in [(&absent, &present), (&present, &absent)] {
                let resource = Binary("∨", a.clone().into(), b.clone().into());
                let mut facts = [(&unknown, false), (&resource, false), (&op, true), (&alias, false)];
                assert_eq!(select(&goal, &facts, &signed), Some(0b1110));
                assert_eq!(select(&goal, &facts, &BTreeSet::from([0])), None);
                facts[2] = (&unknown, true);
                assert_eq!(select(&goal, &facts, &signed), None);
            }
        }
        let le = C("≤", Var(0), Var(3));
        assert_eq!(select(&goal, &[(&le, false); 4], &signed), None);
    }

    #[test]
    fn selected_premises_suffice_for_each_small_interval() {
        // Check all assignments to start, end and lane, including assignments
        // violating facts *omitted* by the selector. Independent of Lean.
        let mut covered = 0;
        for room in 0..=4 {
            let space = C("≥", Sub(Var(1).into(), Var(0).into()), Lit(room));
            for lane in 0..=5 {
                let bound = C("≤", Var(2), Lit(lane));
                let branch = Binary("∧", space.clone().into(), C("<", Var(1), Lit(5)).into());
                let goal = C("≤", Add(Var(0).into(), Var(2).into()), Var(1));
                let facts = [(&Bool(true), false), (&branch, true), (&Bool(true), false), (&bound, false)];
                let mask = select(&goal, &facts, &BTreeSet::new());
                assert_eq!(mask.is_some(), room > 0 && lane <= room);
                if let Some(mask) = mask {
                    let mut witnesses = 0;
                    for x in 0..=6 {
                        for y in 0u64..=6 {
                            for z in 0..=6 {
                                if (mask & 2 == 0 || (y.saturating_sub(x) >= room && y < 5))
                                    && (mask & 8 == 0 || z <= lane) {
                                    assert!(x + z <= y);
                                    witnesses += 1;
                                }
                            }
                        }
                    }
                    assert!(witnesses > 0);
                    covered += 1;
                }
            }
        }
        assert_eq!(covered, 14);
    }
}
