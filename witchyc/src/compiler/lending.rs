//! Where a name is last used in a block. A reference keeps its source lent until then.
use crate::ast as a;

/// The last statement at or after `from` that names `name`, if any.
pub(super) fn last(body: &[a::Statement], from: usize, name: &str) -> Option<usize> {
    let _loan_time = super::loan_time::span();
    (from..body.len()).rev().find(|index| statement(&body[*index], name, false))
}
/// As `last`, for a value its scope's end disposes of: where `disposed`, a disposal the
/// scope's end asks for is a use too, since the disposal reads what the value borrows.
pub(super) fn last_held(body: &[a::Statement], from: usize, name: &str, disposed: bool) -> Option<usize> {
    let _loan_time = super::loan_time::span();
    (from..body.len()).rev().find(|index| statement(&body[*index], name, disposed))
}
/// Where a name's value may be read once a block is left: after it, and where a `break` and a
/// `continue` that leave it go. None of them for a name the block itself made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Beyond { pub after: bool, pub at_break: bool, pub at_continue: bool }
impl Beyond {
    pub fn any(self) -> bool { self.after || self.at_break || self.at_continue }
}
/// The index `last_live` gives for a value still read once the block is left.
pub(super) const BEYOND: usize = usize::MAX;

/// As `last_held`, for a local that an assignment gives new loans (strong update, OWNERSHIP-
/// DESIGN §4): the last statement at or after `from` that the value held at `from` may reach
/// before it is read for the last time. `name = value` with a `value` that does not read it ends it,
/// in a branch or a loop's body for the paths that come there. What is read after that is the
/// new value, which holds loans of its own from there.
pub(super) fn last_live(body: &[a::Statement], from: usize, name: &str, beyond: Beyond) -> Option<usize> {
    let _loan_time = super::loan_time::span();
    let mut last = beyond.after.then_some(BEYOND);
    let mut read = beyond.after;
    for (index, s) in body.iter().enumerate().skip(from).rev() {
        let before = live(s, name, Beyond { after: read, ..beyond });
        if before && !read { last = Some(index); } else if !before { last = None; }
        read = before;
    }
    last
}
/// Whether the value `name` has before the block may be read, in it or after.
pub(super) fn live_before(body: &[a::Statement], name: &str, beyond: Beyond) -> bool {
    body.iter().rev().fold(beyond.after, |after, s| live(s, name, Beyond { after, ..beyond }))
}
/// Whether the value `name` has where a loop goes round may be read: by its condition, by its
/// body, or after it.
pub(super) fn live_at_head(condition: Option<&a::Expr>, invariants: &[a::Expr], body: &[a::Statement], name: &str, after: bool) -> bool {
    let named = after || condition.is_some_and(|e| expr(e, name)) || invariants.iter().any(|e| expr(e, name));
    named || live_before(body, name, Beyond { after: false, at_break: after, at_continue: false })
}
fn live(s: &a::Statement, name: &str, beyond: Beyond) -> bool {
    use a::Statement as S;
    match s {
        S::Assign { target, operation: "=", value } if matches!(&target.kind, a::Expression::Name(n) if n == name) => expr(value, name),
        S::Return(value, _) => value.as_ref().is_some_and(|v| expr(v, name)),
        S::Break(_) => beyond.at_break,
        S::Continue(_) => beyond.at_continue,
        S::Unreachable(_) => false,
        S::Guard { value, failure, .. } => expr(value, name) || beyond.after || live_before(&failure.body, name, beyond),
        S::While { condition, invariants, body } => live_at_head(Some(condition), invariants, body, name, beyond.after),
        S::For { start, end, invariants, body, .. } => expr(start, name) || end.as_ref().is_some_and(|e| expr(e, name)) || live_at_head(None, invariants, body, name, beyond.after),
        S::If { condition, yes, no } => expr(condition, name) || live_before(yes, name, beyond) || live_before(no, name, beyond),
        S::Match { value, arms } => expr(value, name) || arms.is_empty() && beyond.after || arms.iter().any(|arm| live_before(&arm.body, name, beyond)),
        S::Choose { inner, .. } => live(inner, name, beyond),
        S::Using { value, body, .. } => expr(value, name) || live_before(body, name, beyond),
        S::Block(body) => live_before(body, name, beyond),
        _ => beyond.after || statement(s, name, false),
    }
}
/// Whether a loop in the statement has a body that a statement of its own leaves: what comes before
/// that may be on no way back to what the loop read.
pub(super) fn loop_leaves(s: &a::Statement) -> bool {
    use a::Statement as S;
    let any = |body: &[a::Statement]| body.iter().any(loop_leaves);
    match s {
        S::While { body, .. } | S::For { body, .. } => body.iter().any(|s| matches!(s, S::Return(..) | S::Break(_) | S::Unreachable(_))) || any(body),
        S::If { yes, no, .. } => any(yes) || any(no),
        S::Match { arms, .. } => arms.iter().any(|arm| any(&arm.body)),
        S::Guard { failure, .. } => any(&failure.body),
        S::Using { body, .. } | S::Block(body) => any(body),
        S::Choose { inner, .. } => loop_leaves(inner),
        _ => false,
    }
}
/// Whether `name = value` is written anywhere in the block.
pub(super) fn assigns(body: &[a::Statement], name: &str) -> bool { body.iter().any(|s| gives(s, name)) }
fn gives(s: &a::Statement, name: &str) -> bool {
    use a::Statement as S;
    match s {
        S::Assign { target, operation: "=", .. } => matches!(&target.kind, a::Expression::Name(n) if n == name),
        S::Guard { failure, .. } => assigns(&failure.body, name),
        S::If { yes, no, .. } => assigns(yes, name) || assigns(no, name),
        S::Match { arms, .. } => arms.iter().any(|arm| assigns(&arm.body, name)),
        S::While { body, .. } | S::For { body, .. } | S::Using { body, .. } | S::Block(body) => assigns(body, name),
        S::Choose { inner, .. } => gives(inner, name),
        _ => false,
    }
}
/// Whether the statement holds others, and one of them is `name = value`.
pub(super) fn assigns_inside(s: &a::Statement, name: &str) -> bool { !matches!(s, a::Statement::Assign { .. }) && gives(s, name) }
/// Whether a function's body or clauses use `name` anywhere.
pub(super) fn function_names(f: &a::Function, name: &str) -> bool {
    fn clause(p: &a::Postcondition, name: &str) -> bool {
        match &p.kind {
            a::PostconditionKind::Predicate(e) => expr(e, name),
            a::PostconditionKind::Match { value, arms } => expr(value, name) || arms.iter().any(|arm| arm.clauses.iter().any(|inner| clause(inner, name))),
        }
    }
    block(&f.body, name) || f.requires.iter().any(|e| expr(e, name)) || f.ensures.iter().any(|p| clause(p, name))
}
/// Whether any statement of the block uses `name`.
pub(super) fn block(body: &[a::Statement], name: &str) -> bool { held(body, name, false) }
/// As `block`; where `disposed`, a disposal of `name` that a scope's end asks for is a use.
pub(super) fn held(body: &[a::Statement], name: &str, disposed: bool) -> bool {
    let _loan_time = super::loan_time::span();
    within(body, name, disposed)
}
fn within(body: &[a::Statement], name: &str, disposed: bool) -> bool { body.iter().any(|s| statement(s, name, disposed)) }
fn statement(s: &a::Statement, name: &str, disposed: bool) -> bool {
    use a::Statement as S;
    let block = |body: &[a::Statement], name: &str| within(body, name, disposed);
    match s {
        S::Bind { value, .. } | S::Open { value, .. } | S::OpenFields { value, .. } | S::Expr(value) => expr(value, name),
        S::Guard { value, failure, .. } => expr(value, name) || block(&failure.body, name),
        S::Assign { target, value, .. } => expr(target, name) || expr(value, name),
        S::Return(value, _) => value.as_ref().is_some_and(|v| expr(v, name)),
        S::While { condition, invariants, body } => expr(condition, name) || invariants.iter().any(|e| expr(e, name)) || block(body, name),
        S::For { start, end, body, .. } => expr(start, name) || end.as_ref().is_some_and(|e| expr(e, name)) || block(body, name),
        S::If { condition, yes, no } => expr(condition, name) || block(yes, name) || block(no, name),
        S::Match { value, arms } => expr(value, name) || arms.iter().any(|arm| block(&arm.body, name)),
        S::Choose { inner, .. } => statement(inner, name, disposed),
        S::Yield { value, .. } => expr(value, name),
        S::Proof(_) | S::Break(_) | S::Continue(_) | S::Unreachable(_) => false,
        S::Using { value, body, .. } => expr(value, name) || block(body, name),
        S::Block(body) => block(body, name),
        // A disposal a scope's end asks for is not a use of a value that is copied: a
        // reference's loan ends at its last use, and nothing is run for it. For an owner that
        // borrows it is (`disposed`): its `discard` reads what it borrows.
        S::Dispose { name: held, call } => held == name && (disposed || !matches!(&call.kind, a::Expression::Call(callee, _) if matches!(&callee.kind, a::Expression::Field(_, m) if m.starts_with("?drop")))),
        // Unread here, so assumed to name everything: the loan only lasts longer.
        S::Assert(_) => true,
    }
}
/// Whether the expression uses `name`.
pub(super) fn mentions(e: &a::Expr, name: &str) -> bool { expr(e, name) }
/// Whether any part of the expression, itself included, satisfies `test`.
pub(super) fn any(e: &a::Expr, test: &mut dyn FnMut(&a::Expr) -> bool) -> bool {
    use a::Expression as E;
    if test(e) { return true; }
    match &e.kind {
        E::Name(_) | E::Unit | E::Integer(_) | E::Float(_) | E::Bool(_) | E::SourceSite(_) => false,
        E::Forall { lower, upper, body, .. } => any(lower, test) || any(upper, test) || any(body, test),
        E::SpecCase { value, arms, .. } => any(value,test) || arms.iter().any(|(_,_,e)|any(e,test)),
        E::Array(items) => items.iter().any(|e| any(e, test)),
        E::Repeat(e, _) | E::Unary(_, e) | E::Try(e) | E::Field(e, _) | E::Labelled(_, e) | E::Matches(e, _) => any(e, test),
        E::Binary(_, a, b) | E::Index(a, b) => any(a, test) || any(b, test),
        E::Conditional(c, a, b) => any(c, test) || any(a, test) || any(b, test),
        E::Call(callee, args) => any(callee, test) || args.iter().any(|e| any(e, test)),
        E::Record(fields) => fields.iter().any(|(_, e)| any(e, test)),
        E::Inject(_, payload) => payload.as_ref().is_some_and(|e| any(e, test)),
    }
}
fn expr(e: &a::Expr, name: &str) -> bool {
    use a::Expression as E;
    match &e.kind {
        E::Name(n) => n == name,
        E::Unit | E::Integer(_) | E::Float(_) | E::Bool(_) | E::SourceSite(_) => false,
        E::Forall { lower, upper, body, .. } => expr(lower, name) || expr(upper, name) || expr(body, name),
        E::SpecCase { value, arms, .. } => expr(value,name) || arms.iter().any(|(_,b,e)|b.as_deref()!=Some(name) && expr(e,name)),
        E::Array(items) => items.iter().any(|e| expr(e, name)),
        E::Repeat(e, _) | E::Unary(_, e) | E::Try(e) | E::Field(e, _) | E::Labelled(_, e) | E::Matches(e, _) => expr(e, name),
        E::Binary(_, a, b) | E::Index(a, b) => expr(a, name) || expr(b, name),
        E::Conditional(c, a, b) => expr(c, name) || expr(a, name) || expr(b, name),
        E::Call(callee, args) => expr(callee, name) || args.iter().any(|e| expr(e, name)),
        E::Record(fields) => fields.iter().any(|(_, e)| expr(e, name)),
        E::Inject(_, payload) => payload.as_ref().is_some_and(|e| expr(e, name)),
    }
}
