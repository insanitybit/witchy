//! Impl intersection compares two sets of binders. A declaration's
//! equations share one set. Both comparisons inspect only existing
//! terms. Forming new applications would use unrelated bounds.
use super::{Extent, FunctionId, Kind, Ty, Types};
use crate::compiler::impls::{IMPL, Impl};

#[derive(Clone, Copy, PartialEq)]
struct Term(usize, Ty);

pub(super) struct Comparison {
    owner: FunctionId,
    counts: [usize; 2],
    bound: Vec<Option<Term>>,
    remaining: usize,
}

impl Comparison {
    pub(super) fn outputs(owner: FunctionId, count: usize) -> Self {
        Self { owner, counts: [count, 0], bound: vec![None; count], remaining: 16384 }
    }

    /// Contradictions are permanent. Success leaves the written premise
    /// in place for the caller to discharge, including any open sizes.
    pub(super) fn equate(&mut self, types: &Types, left: Ty, right: Ty) -> super::Result<bool> {
        types.compatible(self, vec![(Term(0, left), Term(0, right))])
            .ok_or_else(|| super::error("associated type equations exceed the comparison limit"))
    }

    fn slot(&self, Term(side, ty): Term) -> Option<usize> {
        let Ty::Param { owner, index } = ty else { return None };
        if owner != self.owner { return None; }
        let index = index as usize;
        (index < self.counts[side]).then_some(index + side * self.counts[0])
    }

    fn walk(&mut self, mut t: Term) -> Option<Term> {
        self.remaining = self.remaining.checked_sub(1)?;
        while let Some(next) = self.slot(t).and_then(|i| self.bound[i]) {
            self.remaining = self.remaining.checked_sub(1)?;
            t = next;
        }
        Some(t)
    }

    // Check finite types using just the arguments in the header. No
    // descent into private fields, associated outputs or symbolic sums.
    fn occurs(&mut self, types: &Types, slot: usize, term: Term, stack: &mut Vec<Term>) -> Option<bool> {
        stack.push(term);
        while let Some(next) = stack.pop() {
            let t = self.walk(next)?;
            if self.slot(t) == Some(slot) { return Some(true); }
            if !types.concrete(t.1) {
                types.pair_heads(t.1, t.1, &mut |arg, _| stack.push(Term(t.0, arg)));
            }
        }
        Some(false)
    }
}

impl Types {
    pub(in crate::compiler) fn headers_intersect(&self, left: &Impl, right: &Impl) -> bool {
        if left.arguments.len() != right.arguments.len() { return false; }
        let counts = [left, right].map(|i| i.parameters.iter().take_while(|p| !p.contains('.')).count());
        let mut comparison = Comparison {
            owner: IMPL, counts, bound: vec![None; counts[0] + counts[1]], remaining: 16384,
        };
        let mut equations = Vec::with_capacity(1 + left.arguments.len());
        for (&a, &b) in left.arguments.iter().zip(&right.arguments) {
            equations.push((Term(0, a), Term(1, b)));
        }
        equations.push((Term(0, left.this), Term(1, right.this)));
        // Exhaustion cannot establish disjointness.
        self.compatible(&mut comparison, equations).unwrap_or(true)
    }

    fn compatible(&self, comparison: &mut Comparison, mut equations: Vec<(Term, Term)>) -> Option<bool> {
        let mut stack = Vec::new();
        while let Some((a, b)) = equations.pop() {
            let (a, b) = (comparison.walk(a)?, comparison.walk(b)?);
            if a == b || (a.1 == b.1 && self.concrete(a.1)) { continue; }
            // A hidden associated output is unknown on each encounter.
            // Different open arithmetic terms may denote the same number.
            let unknown = |t: Term| match t.1 {
                Ty::Param { .. } => comparison.slot(t).is_none(),
                Ty::Const(_) => self.constant(t.1).is_some_and(|c| !c.closed()),
                // A tail can add labels when the caller supplies the row.
                Ty::Aggregate(i) if comparison.owner != IMPL =>
                    self.aggregates[i as usize].fields.first().is_some_and(|f| f.name == "#row"),
                Ty::Sum(i) if comparison.owner != IMPL =>
                    self.sums[i as usize].names.first().is_some_and(|s| s == "#row"),
                _ => false,
            };
            if unknown(a) || unknown(b) { continue; }
            if let Some((slot, other)) = comparison.slot(a).map(|i| (i, b))
                .or_else(|| comparison.slot(b).map(|i| (i, a))) {
                if comparison.occurs(self, slot, other, &mut stack)? { return Some(false); }
                comparison.bound[slot] = Some(other);
            } else if !self.pair_heads(a.1, b.1, &mut |l, r| equations.push((Term(a.0, l), Term(b.0, r)))) {
                return Some(false);
            }
        }
        Some(true)
    }

    fn pair_heads(&self, a: Ty, b: Ty, pair: &mut dyn FnMut(Ty, Ty)) -> bool {
        match (a, b) {
            (Ty::Pointer(l, x), Ty::Pointer(r, y)) if l == r => pair(self.element_layouts[x as usize].element, self.element_layouts[y as usize].element),
            (Ty::Token(l, x), Ty::Token(r, y)) if l == r => pair(self.element_layouts[x as usize].element, self.element_layouts[y as usize].element),
            (Ty::OwnedBox(x), Ty::OwnedBox(y)) => pair(self.element_layouts[x as usize].element, self.element_layouts[y as usize].element),
            (Ty::Allocation(x), Ty::Allocation(y)) if self.element_layouts[x as usize].direct == self.element_layouts[y as usize].direct =>
                pair(self.element_layouts[x as usize].element, self.element_layouts[y as usize].element),
            (Ty::Slice(x), Ty::Slice(y)) if !self.is_str(x) && !self.is_str(y) => pair(self.slice_element(x), self.slice_element(y)),
            (Ty::Borrow { mutable: l, pointee: x }, Ty::Borrow { mutable: r, pointee: y }) if l == r => pair(x.ty(), y.ty()),
            (Ty::Aggregate(x), Ty::Aggregate(y)) => {
                match (self.opaque_returns.get(&x), self.opaque_returns.get(&y)) {
                    (Some((l, u)), Some((r, v))) if l == r => return arguments(u, v, pair),
                    (None, None) => {}
                    _ => return false,
                }
                let (x, y) = (&self.aggregates[x as usize], &self.aggregates[y as usize]);
                match (&x.origin, &y.origin) {
                    (Some((l, u)), Some((r, v))) if l == r => return arguments(u, v, pair),
                    (None, None) => match (&x.kind, &y.kind) {
                        (Kind::Array(t, n), Kind::Array(u, m)) if n == m || !matches!((n, m), (Extent::Fixed(_), Extent::Fixed(_))) => pair(*t, *u),
                        (Kind::Record(_), Kind::Record(_)) if x.fields.len() == y.fields.len() => {
                            for (l, r) in x.fields.iter().zip(&y.fields) {
                                if l.name != r.name { return false; }
                                pair(l.ty, r.ty);
                            }
                        }
                        _ => return false,
                    }
                    _ => return false,
                }
            }
            (Ty::Sum(x), Ty::Sum(y)) => {
                let (x, y) = (&self.sums[x as usize], &self.sums[y as usize]);
                return match (&x.origin, &y.origin) {
                    (Some((l, u)), Some((r, v))) if l == r => arguments(u, v, pair),
                    (None, None) if x.anonymous == y.anonymous && x.names == y.names => arguments(&x.arms, &y.arms, pair),
                    _ => false,
                };
            }
            _ => return false,
        }
        true
    }
}

fn arguments(left: &[Ty], right: &[Ty], pair: &mut dyn FnMut(Ty, Ty)) -> bool {
    if left.len() != right.len() { return false; }
    for (&a, &b) in left.iter().zip(right) { pair(a, b); }
    true
}
