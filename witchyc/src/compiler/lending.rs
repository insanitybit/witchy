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
/// As `last_held`, for a local that an assignment gives new loans (strong update, OWNERSHIP-
/// DESIGN §4): its value is live only up to its last read before an assignment of this block,
/// `name = value` with a `value` that does not read it. What comes after that statement reads
/// the new value, which holds loans of its own from there.
pub(super) fn last_live(body: &[a::Statement], from: usize, name: &str, disposed: bool) -> Option<usize> {
    let _loan_time = super::loan_time::span();
    let mut last = None;
    for (index, s) in body.iter().enumerate().skip(from) {
        if let a::Statement::Assign { target, operation: "=", value } = s
            && matches!(&target.kind, a::Expression::Name(n) if n == name) && !expr(value, name) { break; }
        if statement(s, name, disposed) { last = Some(index); }
    }
    last
}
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
