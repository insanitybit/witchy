//! Carry a verified scalar result into a caller without requiring the caller to
//! make a no-panic promise. This is a goal selector. Only verification of the
//! callee and the selected site, followed by the ordinary coverage audit, can
//! authorize removing a check. Keep a small, independent sequent so complex
//! unrelated hypotheses never make the optional proof harder.
use super::*;

// These are selection budgets only. Past them the ordinary runtime
// check remains. Bound the filter even across many disjoint branches.
pub(super) const MAX_RESULTS: usize = 256;
const MAX_OBLIGATIONS: usize = 32;
const MAX_PREMISES: usize = 256;

/// The successful edge of a comparison, represented as left < (or ≤) right.
/// Negate the relation itself. Never take either conjunct of a negated AND.
pub(super) fn ordered(fact: &Prop) -> Option<(&Math, &Math, bool)> {
    let (inner, negated) = match fact {
        Prop::Not(inner) => (&**inner, true),
        other => (other, false),
    };
    let Prop::Compare(op, x, y) = inner else {
        return None;
    };
    let (low, high, strict) = match *op {
        "<" => (x, y, true),
        "≤" => (x, y, false),
        ">" => (y, x, true),
        "≥" => (y, x, false),
        _ => return None,
    };
    Some(if negated {
        (high, low, !strict)
    } else {
        (low, high, strict)
    })
}

/// Select a small path condition, e.g. the fallthrough of
/// `if size < capacity || disabled: return`. Keep the *entire* original
/// premise for Lean. Refuse disjunctions or a negated conjunction. Limit
/// even the unrelated sides to small comparisons on scalar values.
fn guard(
    p: &Prop,
    negated: bool,
    depth: u8,
    accepts: &impl Fn(&Math, &Math, bool) -> bool,
) -> Option<bool> {
    if depth == 0 {
        return None;
    }
    let atom = |m: &Math| matches!(m, Math::Literal(_) | Math::Binding(_));
    match p {
        Prop::Not(inner) => guard(inner, !negated, depth - 1, accepts),
        Prop::Binary(op, l, r) if *op == if negated { "∨" } else { "∧" } => {
            let left = guard(l, negated, depth - 1, accepts)?;
            let right = guard(r, negated, depth - 1, accepts)?;
            Some(left || right)
        }
        Prop::Bool(_) => Some(false),
        Prop::Truth(v) if atom(v) => Some(false),
        Prop::Compare(_, a, b) if atom(a) && atom(b) => {
            Some(ordered(p).is_some_and(|(low, high, open)| {
                if negated {
                    accepts(high, low, !open)
                } else {
                    accepts(low, high, open)
                }
            }))
        }
        _ => None,
    }
}

impl Context<'_> {
    pub(super) fn result_index(&mut self, index: Math, length: Math, node: usize) {
        let Math::Binding(id) = index else { return };
        if !self.bounded_results.contains(&id)
            || self.signed.contains(&id)
            || self.nodes >= NODES
            || self.obligations.len() >= MAX_OBLIGATIONS
            || self.hypotheses.len() > MAX_PREMISES
        {
            return;
        }
        // Use only simple inequalities on naturals. When the result was
        // overwritten, or control flow killed a premise, retain the check.
        let natural = |x: &Math| match x {
            Math::Literal(_) => true,
            Math::Binding(k) => !self.signed.contains(k),
            _ => false,
        };
        if !natural(&length) {
            return;
        }
        for post in self.hypotheses.iter().rev() {
            let Some((low, cap, strict)) = ordered(post) else {
                continue;
            };
            if *low != index || !natural(cap) {
                continue;
            }
            let fits = |min: &Math, open: bool| {
                if cap == min {
                    return strict || open;
                }
                match (cap, min) {
                    (Math::Literal(a), Math::Literal(b)) => a < b,
                    _ => false,
                }
            };
            let mut premises = vec![post.clone()];
            if !fits(&length, false) {
                let Some(guard) = self.hypotheses.iter().rev().find(|p| {
                    guard(p, false, 4, &|min, limit, open| {
                        *limit == length && fits(min, open)
                    }) == Some(true)
                }) else {
                    continue;
                };
                premises.push(guard.clone());
            }
            self.nodes += 1;
            self.obligations.push(Obligation {
                kind: Kind::Lemma("  intros\n  witchy_inline_omega\n"),
                goal: Prop::Compare("<", index, length),
                hypotheses: self.hypotheses.isolated(premises),
                what: "an index supplied by a verified call",
                near: self.near,
                clause: None,
                site: None,
                note: String::new(),
            });
            self.covered.insert(node);
            break;
        }
    }
}
