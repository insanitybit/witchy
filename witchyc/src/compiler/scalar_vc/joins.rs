//! Prove bounds across consecutive choices without enumerating their paths.
//! Keep the premises and conclusion. Derive a disjunction of equalities for
//! each joined value, so Lean's lia can use bounds common to the two arms.
use super::{Math, Prop};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

// A displacement from the same value on both sides is useful to lia.
fn base(value: &Math) -> Option<u32> {
    match value {
        Math::Binding(x) => Some(*x),
        Math::Add(a, b) => match (&**a, &**b) {
            (Math::Binding(x), Math::Literal(_)) | (Math::Literal(_), Math::Binding(x)) => Some(*x),
            _ => None,
        },
        _ => None,
    }
}

// An assignment first names the sum, then the join names the assigned value.
// For example, from h : g → y = x + 1 and k : g → z = y, prove g → z = x + 1.
type Guarded<'a> = (&'a Prop, &'a Math, usize);
fn arm(facts: &BTreeMap<u32, Guarded<'_>>, (guard, rhs, index): Guarded<'_>) -> Option<(u32, String)> {
    if let Math::Binding(tmp) = rhs
        && let Some(&(other, sum, definition)) = facts.get(tmp)
        && guard == other
    {
        return Some((base(sum)?, format!("(fun h => (h{index} h).trans (h{definition} h))")));
    }
    Some((base(rhs)?, format!("h{index}")))
}

// A match carries the facts together: ((... ∧ y = x + 1) ∧ z = y).
fn matched(p: &Prop) -> Option<(u32, u32)> {
    let Prop::Binary("∧", before, last) = p else { return None };
    let Prop::Compare("=", Math::Binding(out), Math::Binding(tmp)) = &**last else { return None };
    let Prop::Binary("∧", _, assignment) = &**before else { return None };
    let Prop::Compare("=", Math::Binding(name), sum) = &**assignment else { return None };
    if name != tmp { return None; }
    Some((*out, base(sum)?))
}

pub(super) fn tactic(binders: usize, facts: &[&Prop]) -> Option<String> {
    // Bound the extra proof text and the context fed to lia. Larger
    // contexts still have the ordinary tactics and statement budget.
    if !(4..=128).contains(&binders) || !(4..=256).contains(&facts.len()) { return None; }
    let mut guarded = BTreeMap::new();
    let mut outputs = BTreeSet::new();
    let mut chained = false;
    let mut steps = String::new();
    for (i, &p) in facts.iter().enumerate() {
        let (out, input) = match p {
            Prop::Binary("→", guard, equation) => {
                let Prop::Compare("=", Math::Binding(out), rhs) = &**equation else { continue };
                let current = (&**guard, rhs, i);
                let Some(previous) = guarded.insert(*out, current) else { continue };
                let Prop::Not(positive) = &**guard else { continue };
                if positive.as_ref() != previous.0 { continue; }
                let Some((x, yes)) = arm(&guarded, previous) else { continue };
                let Some((y, no)) = arm(&guarded, current) else { continue };
                if x != y { continue; }
                write!(steps, "; have := Or.imp {yes} {no} (Classical.em _)").unwrap();
                (*out, x)
            }
            Prop::Binary("∨", left, right) => {
                let Some(pair) = matched(left) else { continue };
                if matched(right) != Some(pair) { continue; }
                let project = "(fun h => h.2.trans h.1.2)";
                write!(steps, "; have := Or.imp {project} {project} h{i}").unwrap();
                pair
            }
            _ => continue,
        };
        chained |= outputs.contains(&input);
        outputs.insert(out);
    }
    if !chained { return None; }
    let mut proof = format!("(intro{}", " _".repeat(binders));
    for i in 0..facts.len() { write!(proof, " h{i}").unwrap(); }
    // Keep the proof in the expected theorem. The module audit rejects
    // auxiliary theorems, including the ones lia creates by default.
    write!(proof, "{steps}; lia (branches := 0) -abstractProof)").unwrap();
    Some(proof)
}
