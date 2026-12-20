//! What a `match` arm binds, kept past the arm's first `yield`.
//!
//! An arm's binding is in scope in the arm alone, and a step that resumes after a `yield` is
//! outside it. So an arm that yields binds each name by a `let` of its own (`Some(gen#arm#x):
//! let x = gen#arm#x`), and `x` is then kept as any other local is, by what checking the body
//! finds (`Flattener::slot`). `for x in source:` is such a `match` too. Where no step after the
//! first names `x`, the lowering puts the binding back as it was written, and nothing is kept.
use super::{contains_yield, marked, rewrite, yields, YIELD};
use crate::ast::*;
use std::collections::BTreeMap;

const ARM: &str = "gen#arm#";

fn bare(name: &str) -> (&str, bool) { match name.strip_prefix("mut ") { Some(name) => (name, true), None => (name, false) } }

/// Every arm that yields, each name it binds bound by a `let`. A name the generator binds
/// anywhere else stays as it is: a `gen fn` names each local it keeps once.
pub(super) fn bound(body: Vec<Statement>, parameters: &[(String, Type)]) -> Vec<Statement> {
    let mut times: BTreeMap<String, usize> = parameters.iter().map(|(n, _)| (n.clone(), 1)).collect();
    let mut count = |name: &str| *times.entry(bare(name).0.to_owned()).or_default() += 1;
    let mut arms = false;
    let body = rewrite(body, &mut |statement| {
        match &statement {
            Statement::Bind { name, .. } | Statement::Choose { name, .. } | Statement::Using { name, .. } | Statement::Guard { binding: name, .. } => count(name),
            Statement::Open { names, .. } => names.iter().for_each(|n| count(n)),
            Statement::OpenFields { fields, .. } => fields.iter().for_each(|(_, n)| count(n)),
            Statement::For { index, binding, .. } => index.iter().chain([binding]).for_each(|n| count(n)),
            Statement::Match { arms: all, .. } => for arm in all {
                arms |= contains_yield(&arm.body);
                arm.binding.iter().chain(&arm.open).for_each(|n| count(n));
            },
            _ => {}
        }
        vec![statement]
    });
    if !arms { return body; }
    rewrite(body, &mut |mut statement| {
        if yields(&statement) && let Statement::Match { arms, .. } = &mut statement {
            for arm in arms.iter_mut().filter(|arm| contains_yield(&arm.body)) {
                let mut lets = Vec::new();
                for name in arm.binding.iter_mut().chain(&mut arm.open) {
                    let (plain, mutable) = bare(name);
                    if plain == "_" || plain.contains('#') || times.get(plain) != Some(&1) { continue; }
                    let plain = plain.to_owned();
                    *name = format!("{ARM}{plain}");
                    lets.push(Statement::Bind { mutable, value: Expr { kind: Expression::Name(name.clone()), span: 0..0 }, name: plain, ty: None, proof: None });
                }
                arm.body.splice(0..0, lets);
            }
        }
        vec![statement]
    })
}

/// The name a `let` of `bound` gives its arm's value, and whether it is `mut`.
fn made(statement: &Statement) -> Option<(&str, bool)> {
    match statement {
        Statement::Bind { name, mutable, value: Expr { kind: Expression::Name(from), .. }, .. } if from.strip_prefix(ARM) == Some(name) => Some((name, *mutable)),
        _ => None,
    }
}
/// The names `bound` gave a `let`, and whether each is `mut`.
pub(super) fn names(body: &[Statement]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    rewrite(body.to_vec(), &mut |statement| { out.extend(made(&statement).map(|(n, m)| (n.to_owned(), m))); vec![statement] });
    out
}
/// The body with each `let` of `bound` that no step after the arm's first needs taken out again,
/// with the place marked before it.
pub(super) fn folded(body: Vec<Statement>) -> Vec<Statement> {
    rewrite(body, &mut |mut statement| {
        if let Statement::Match { arms, .. } = &mut statement {
            for arm in arms {
                let mut count = 0;
                while let Some(at) = arm.body[count..].iter().position(|s| marked(s).is_none()).map(|skip| count + skip).filter(|at| made(&arm.body[*at]).is_some()) { count = at + 1; }
                if count == 0 { continue; }
                let mut lets: Vec<Statement> = arm.body.drain(..count).collect();
                let later = later(&arm.body);
                let mut kept = Vec::new();
                while !lets.is_empty() {
                    let at = lets.iter().position(|s| marked(s).is_none()).expect("a `let`");
                    let group: Vec<Statement> = lets.drain(..=at).collect();
                    let (name, mutable) = made(&group[at]).map(|(n, m)| (n.to_owned(), m)).expect("a `let`");
                    if later.contains(&format!("Name({name:?})")) { kept.extend(group); continue; }
                    for bound in arm.binding.iter_mut().chain(&mut arm.open) {
                        if bound.strip_prefix(ARM) == Some(&name) { *bound = if mutable { format!("mut {name}") } else { name.clone() }; }
                    }
                }
                arm.body.splice(0..0, kept);
            }
        }
        vec![statement]
    })
}
/// What of an arm's body runs in a later step than its first, as `Flattener::arm` cuts it.
fn later(body: &[Statement]) -> String {
    let Some(at) = body.iter().position(yields) else { return String::new() };
    let mut out = format!("{:?}", &body[at + 1..]);
    let leading = |branch: &[Statement]| branch.iter().find(|s| marked(s).is_none()).is_some_and(|s| matches!(s, Statement::Yield { name, .. } if name == YIELD));
    match &body[at] {
        Statement::Yield { .. } => {}
        Statement::If { yes, no, .. } => {
            let short = [yes, no].iter().all(|branch| branch.iter().all(|s| marked(s).is_some()) || leading(branch) || !branch.iter().any(yields));
            for branch in [yes, no] {
                let skip = if short && leading(branch) { branch.iter().position(|s| marked(s).is_none()).map_or(0, |at| at + 1) } else { 0 };
                out.push_str(&format!("{:?}", &branch[skip..]));
            }
        }
        other => out.push_str(&format!("{other:?}")),
    }
    out
}
