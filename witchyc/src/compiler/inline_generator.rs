//! `for item in g(arguments):` over a `gen fn` that can run in place: the generator's body as
//! written, its names made hidden ones, each `yield value` the loop's body with `item` bound to
//! the value. No record is made and nothing is saved between steps: the generator's locals are
//! the loop's locals (docs/wasm-generators.md, "A `for` over a generator").
//!
//! The shape, with `stop` a hidden Bool:
//!
//!     let parameters = arguments; var stop = false
//!     while true:
//!         <the generator's body, where `yield value` is
//!             let item = value
//!             while true:  <the loop's body: `continue` is `break`, `break` is `stop = true; break`>
//!                          break
//!             if stop: break
//!          a `return` of the generator is `stop = true; break`, and after each loop of the
//!          generator `if stop: break` leaves the next one out>
//!         break
//!
//! Nothing here is trusted: the result is checked as code the program wrote. The checker
//! decides whether to use it (check.rs: not in a function with a proof, and every name the
//! generator's body calls or reads is one the loop's function may call or read).
use crate::ast::{self as a, Expression, Statement};
use std::collections::BTreeSet;

/// The key suffix of an adapting generator in `Program::inline_generators`.
pub(crate) const ADAPTER: &str = "#adapter";

/// A generator that adapts another sequence: its body one `for item in source:` over one of its
/// parameters, whose body is `yield value` or `if condition: yield value`, where `value` and
/// `condition` name only `item` and the other parameters, and call only those (`map`,
/// `filter`). Its parameter of the source, `item`, the condition and the value.
pub(crate) fn adapter(f: &a::Function) -> Option<(usize, &str, Option<&a::Expr>, &a::Expr)> {
    if !f.requires.is_empty() || !f.ensures.is_empty() { return None; }
    let [Statement::For { index: None, binding, start, end: None, invariants, body }] = f.body.as_slice() else { return None };
    let Expression::Name(source) = &start.kind else { return None };
    let at = f.parameters.iter().position(|(n, _)| n == source)?;
    if !invariants.is_empty() || f.parameters.iter().any(|(n, _)| n == binding) { return None; }
    let (condition, value) = match body.as_slice() {
        [Statement::Yield { value, .. }] => (None, value),
        [Statement::If { condition, yes, no }] if no.is_empty() => match yes.as_slice() {
            [Statement::Yield { value, .. }] => (Some(condition), value),
            _ => return None,
        },
        _ => return None,
    };
    let names: Vec<&str> = f.parameters.iter().map(|(n, _)| n.as_str()).filter(|n| n != source).chain([binding.as_str()]).collect();
    fn plain(e: &a::Expr, names: &[&str]) -> bool {
        match &e.kind {
            Expression::Name(n) => names.contains(&n.as_str()),
            Expression::Call(callee, arguments) => matches!(&callee.kind, Expression::Name(n) if names.contains(&n.as_str())) && arguments.iter().all(|e| plain(e, names)),
            _ => false,
        }
    }
    if !plain(value, &names) || condition.is_some_and(|c| !plain(c, &names)) { return None; }
    Some((at, binding, condition, value))
}

/// `for binding in g(arguments): body` over an adapting generator, as the loop over its source:
///
///     let parameters = their arguments
///     for item in source:
///         if condition:            (for one that has one)
///             let binding: Result = value
///             body
///
/// The loop's `break` and `continue` are the source loop's own. A source that is made by a
/// call (a range, a generator, another adapter) is looped over as written, so that loop runs
/// in place too; the other arguments are then bound before it is made, so each is one whose
/// making does nothing: a name, a reference to one, or a closure literal of those. Any other
/// source is bound in its turn, so what it borrows stays lent for the whole loop, as the
/// adapter holding it would keep it. Each binding has the parameter's type and the item the
/// generator's result type, as written, where they name none of its type parameters; a type
/// parameter's is the value's own, whatever it is (no value is made another type there). The
/// checker uses this only where the loop as written is accepted (check/statements.rs).
pub(super) fn adapt(generator: &a::Function, arguments: &[a::Expr], binding: &str, body: &[Statement], span: &std::ops::Range<usize>) -> Option<Vec<Statement>> {
    let (source, item, condition, value) = adapter(generator)?;
    if arguments.len() != generator.parameters.len() { return None; }
    fn quiet(e: &a::Expr) -> bool {
        match &e.kind {
            Expression::Name(_) | Expression::Integer(_) | Expression::Bool(_) => true,
            Expression::Unary("&" | "&mut", inner) => matches!(inner.kind, Expression::Name(_)),
            Expression::Call(callee, arguments) => matches!(&callee.kind, Expression::Name(n) if n.starts_with("Closure#")) && arguments.iter().all(quiet),
            _ => false,
        }
    }
    fn mentions(ty: &a::Type, generics: &[String]) -> bool {
        match ty {
            a::Type::Unit | a::Type::Lifetime(_) => false,
            a::Type::Named(name, arguments) => generics.iter().any(|g| name == g || name.split_once('.').is_some_and(|(p, _)| p == g)) || arguments.iter().any(|t| mentions(t, generics)),
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => mentions(inner, generics),
            a::Type::Record(fields) => fields.iter().any(|(_, t)| mentions(t, generics)),
            a::Type::Union(arms) => arms.iter().any(|(_, t)| t.as_ref().is_some_and(|t| mentions(t, generics))),
        }
    }
    let generics = &generator.generics;
    // As written, or a bare type parameter; any other type with one in it is not run in place.
    let typed = |ty: &a::Type| -> Option<Option<a::Type>> {
        if !mentions(ty, generics) { return Some(Some(ty.clone())); }
        matches!(ty, a::Type::Named(n, args) if args.is_empty() && generics.contains(n)).then_some(None)
    };
    // A name the source's making may change: one lent `&mut`, or a method's receiver (which may
    // be lent `&mut` without saying so).
    fn root(e: &a::Expr) -> Option<&str> {
        match &e.kind {
            Expression::Name(n) => Some(n),
            Expression::Field(inner, _) | Expression::Index(inner, _) | Expression::Unary(_, inner) => root(inner),
            _ => None,
        }
    }
    let mut changed = BTreeSet::new();
    arguments[source].clone().visit_mut(&mut |e| {
        match &e.kind {
            Expression::Unary("&mut", inner) => changed.extend(root(inner).map(str::to_owned)),
            Expression::Call(callee, _) => if let Expression::Field(receiver, _) = &callee.kind { changed.extend(root(receiver).map(str::to_owned)) },
            _ => {}
        }
        false
    });
    let mut read = BTreeSet::new();
    for (at, e) in arguments.iter().enumerate() {
        if at != source { e.clone().visit_mut(&mut |e| { if let Expression::Name(n) = &e.kind { read.insert(n.clone()); } false }); }
    }
    // The other arguments are bound before a source made in place, so that is done only where
    // making it cannot change what they read; otherwise each is bound in its written turn.
    let made = match &arguments[source].kind {
        Expression::Call(callee, _) => matches!(&callee.kind, Expression::Name(n) if !n.starts_with("Closure#")),
        _ => false,
    } && changed.is_disjoint(&read);
    if made && !arguments.iter().enumerate().all(|(at, e)| at == source || quiet(e)) { return None; }
    let prefix = format!("adapter#{}.", span.start);
    let hide = |e: &a::Expr| {
        let mut e = e.clone();
        e.visit_mut(&mut |e| { if let Expression::Name(n) = &mut e.kind { *n = format!("{prefix}{n}"); } false });
        e
    };
    let mut out = Vec::new();
    for (at, ((name, ty), value)) in generator.parameters.iter().zip(arguments).enumerate() {
        if at != source || !made { out.push(Statement::Bind { mutable: false, name: format!("{prefix}{name}"), ty: typed(ty)?, value: value.clone(), proof: None }); }
    }
    let mut inner = vec![Statement::Bind { mutable: false, name: binding.to_owned(), ty: typed(&generator.result)?, value: hide(value), proof: None }];
    inner.extend(body.iter().cloned());
    if let Some(condition) = condition { inner = vec![Statement::If { condition: hide(condition), yes: inner, no: Vec::new() }]; }
    // A range written `a..b` is the counting loop `for item in a..b`, not one stepped through
    // its `Iterator`.
    let (start, end) = match &arguments[source].kind {
        _ if !made => (a::Expr { kind: Expression::Name(format!("{prefix}{}", generator.parameters[source].0)), span: arguments[source].span.clone() }, None),
        Expression::Call(callee, bounds) if matches!(&callee.kind, Expression::Name(n) if n == "Range") && bounds.len() == 2 => (bounds[0].clone(), Some(bounds[1].clone())),
        Expression::Call(callee, bounds) if matches!(&callee.kind, Expression::Name(n) if n == "RangeInclusive") && bounds.len() == 2 =>
            (bounds[0].clone(), Some(a::Expr { span: bounds[1].span.clone(), kind: Expression::Unary("..=", Box::new(bounds[1].clone())) })),
        _ => (arguments[source].clone(), None),
    };
    out.push(Statement::For { index: None, binding: format!("{prefix}{item}"), start, end, invariants: Vec::new(), body: inner });
    Some(out)
}

/// What the checker allows of names the generator's body does not bind.
pub(super) struct Allowed<'a> {
    /// A free name (a function, a constant, a type) read or called.
    pub free: &'a dyn Fn(&str) -> bool,
    /// `Type.method(...)`.
    pub static_call: &'a dyn Fn(&str, &str) -> bool,
    /// `value.method(...)` on a value: allowed only when the generator is the loop's module's.
    pub value_calls: bool,
}

pub(super) fn inline(generator: &a::Function, arguments: Vec<a::Expr>, binding: &str, body: &[Statement], span: &std::ops::Range<usize>, allowed: &Allowed) -> Option<Vec<Statement>> {
    if arguments.len() != generator.parameters.len() { return None; }
    let prefix = format!("gen#{}.", span.start);
    let mut bound: BTreeSet<String> = generator.parameters.iter().map(|(n, _)| n.clone()).collect();
    if !binds(&generator.body, &mut bound) { return None; }
    // The declared type of each parameter, by name: a call on one is judged as `Type.method(...)`.
    let typed: std::collections::BTreeMap<String, String> = generator.parameters.iter().filter_map(|(n, ty)| {
        let named = match ty { a::Type::Borrow { inner, .. } => &**inner, other => other };
        match named { a::Type::Named(t, args) if args.is_empty() => Some((n.clone(), t.clone())), _ => None }
    }).collect();
    if !names_allowed(&generator.body, &bound, &typed, allowed) { return None; }
    // Another module's types may be private to it: written types are numbers and Bools then.
    if !allowed.value_calls && !typed_plainly(&generator.body) { return None; }
    let rename = |n: &str| format!("{prefix}{n}");
    // Not `prefix` + a name: a generator name renamed is that, and `stop` is one (review).
    let stop = format!("gen#{}#stop", span.start);
    let e = |kind| a::Expr { kind, span: span.clone() };
    let mut out = Vec::new();
    for ((name, ty), value) in generator.parameters.iter().zip(arguments) {
        out.push(Statement::Bind { mutable: false, name: rename(name), ty: Some(ty.clone()), value, proof: None });
    }
    out.push(Statement::Bind { mutable: true, name: stop.clone(), ty: Some(a::Type::Named("Bool".into(), Vec::new())), value: e(Expression::Bool(false)), proof: None });
    let context = Context { bound: &bound, prefix: &prefix, stop: &stop, binding, body, element: &generator.result, span };
    let mut inner = context.generator_block(&generator.body)?;
    inner.push(Statement::Break(0..0));
    out.push(Statement::While { condition: e(Expression::Bool(true)), invariants: Vec::new(), body: inner });
    Some(out)
}

/// Every name the statements bind, into `out`; false for a form not run in place.
fn binds(statements: &[Statement], out: &mut BTreeSet<String>) -> bool {
    for statement in statements {
        let ok = match statement {
            Statement::Bind { name, .. } => { out.insert(name.clone()); true }
            Statement::Assign { .. } | Statement::Return(_, _) | Statement::Expr(_) | Statement::Break(_) | Statement::Continue(_) | Statement::Yield { .. } => true,
            Statement::If { yes, no, .. } => binds(yes, out) && binds(no, out),
            Statement::While { body, invariants, .. } => invariants.is_empty() && binds(body, out),
            Statement::For { index, binding, body, invariants, .. } => {
                out.insert(binding.clone());
                if let Some(index) = index { out.insert(index.clone()); }
                invariants.is_empty() && binds(body, out)
            }
            Statement::Match { arms, .. } => arms.iter().all(|arm| {
                if let Some(b) = &arm.binding { out.insert(b.clone()); }
                arm.nested.is_none() && arm.open.is_empty() && binds(&arm.body, out)
            }),
            Statement::Block(body) => binds(body, out),
            // Anything else (proofs, `using`, guards, openings, ...) stays a generator.
            _ => false,
        };
        if !ok { return false; }
    }
    true
}

fn names_allowed(statements: &[Statement], bound: &BTreeSet<String>, typed: &std::collections::BTreeMap<String, String>, allowed: &Allowed) -> bool {
    fn expr(e: &a::Expr, bound: &BTreeSet<String>, typed: &std::collections::BTreeMap<String, String>, allowed: &Allowed) -> bool {
        let mut ok = true;
        e.clone().visit_mut(&mut |e| {
            match &e.kind {
                Expression::Call(callee, arguments) => if let Expression::Field(receiver, method) = &callee.kind {
                    match &receiver.kind {
                        // `Type.method(...)`: the owner is judged as the call, not as a free name.
                        Expression::Name(owner) if !bound.contains(owner) => {
                            if !(allowed.static_call)(owner, method) || !arguments.iter().all(|argument| expr(argument, bound, typed, allowed)) { ok = false; }
                            return true;
                        }
                        // `parameter.method(...)` on a parameter of a declared type: as that type's call.
                        Expression::Name(n) if typed.contains_key(n) => {
                            if !allowed.value_calls && !(allowed.static_call)(&typed[n], method) { ok = false; }
                        }
                        _ => { if !allowed.value_calls { ok = false; } }
                    }
                },
                Expression::Name(n) if !bound.contains(n) => { if !(allowed.free)(n) { ok = false; } }
                _ => {}
            }
            false
        });
        ok
    }
    let mut ok = true;
    for statement in statements {
        statement.clone().visit_exprs_mut(&mut |e| { if !expr(e, bound, typed, allowed) { ok = false; } true });
    }
    ok
}

struct Context<'a> {
    bound: &'a BTreeSet<String>,
    prefix: &'a str,
    stop: &'a str,
    binding: &'a str,
    body: &'a [Statement],
    element: &'a a::Type,
    span: &'a std::ops::Range<usize>,
}

impl Context<'_> {
    fn e(&self, kind: Expression) -> a::Expr { a::Expr { kind, span: self.span.clone() } }
    fn hidden(&self, n: &str) -> String { if self.bound.contains(n) { format!("{}{n}", self.prefix) } else { n.to_owned() } }
    fn expr(&self, e: &a::Expr) -> a::Expr {
        let mut e = e.clone();
        e.visit_mut(&mut |e| { if let Expression::Name(n) = &mut e.kind && self.bound.contains(n.as_str()) { *n = format!("{}{n}", self.prefix); } false });
        e
    }
    /// `stop = true; break`.
    fn leave(&self) -> Vec<Statement> {
        vec![Statement::Assign { target: self.e(Expression::Name(self.stop.to_owned())), operation: "=", value: self.e(Expression::Bool(true)) }, Statement::Break(0..0)]
    }
    fn stopped(&self) -> Statement {
        Statement::If { condition: self.e(Expression::Name(self.stop.to_owned())), yes: vec![Statement::Break(0..0)], no: Vec::new() }
    }
    fn generator_block(&self, statements: &[Statement]) -> Option<Vec<Statement>> {
        let mut out = Vec::new();
        for statement in statements {
            match statement {
                Statement::Yield { value, .. } => {
                    // Bound inside the one-pass loop: two `yield`s in a block bind it in two scopes.
                    let mut once = vec![Statement::Bind { mutable: false, name: self.binding.to_owned(), ty: Some(self.element.clone()), value: self.expr(value), proof: None }];
                    once.extend(self.user_block(self.body)?);
                    once.push(Statement::Break(0..0));
                    out.push(Statement::While { condition: self.e(Expression::Bool(true)), invariants: Vec::new(), body: once });
                    out.push(self.stopped());
                }
                Statement::Return(_, _) => out.extend(self.leave()),
                Statement::Bind { mutable, name, ty, value, proof } => out.push(Statement::Bind { mutable: *mutable, name: self.hidden(name), ty: ty.clone(), value: self.expr(value), proof: proof.clone() }),
                Statement::Assign { target, operation, value } => out.push(Statement::Assign { target: self.expr(target), operation, value: self.expr(value) }),
                Statement::Expr(value) => out.push(Statement::Expr(self.expr(value))),
                Statement::Break(at) => out.push(Statement::Break(at.clone())),
                Statement::Continue(at) => out.push(Statement::Continue(at.clone())),
                Statement::If { condition, yes, no } => out.push(Statement::If { condition: self.expr(condition), yes: self.generator_block(yes)?, no: self.generator_block(no)? }),
                Statement::While { condition, body, .. } => {
                    out.push(Statement::While { condition: self.expr(condition), invariants: Vec::new(), body: self.generator_block(body)? });
                    out.push(self.stopped());
                }
                Statement::For { index, binding, start, end, body, .. } => {
                    out.push(Statement::For { index: index.as_ref().map(|i| self.hidden(i)), binding: self.hidden(binding), start: self.expr(start), end: end.as_ref().map(|end| self.expr(end)), invariants: Vec::new(), body: self.generator_block(body)? });
                    out.push(self.stopped());
                }
                Statement::Match { value, arms } => {
                    let mut lowered = Vec::new();
                    for arm in arms {
                        lowered.push(a::MatchArm { variant: arm.variant.clone(), binding: arm.binding.as_ref().map(|b| self.hidden(b)), body: self.generator_block(&arm.body)?, nested: None, open: Vec::new() });
                    }
                    out.push(Statement::Match { value: self.expr(value), arms: lowered });
                }
                Statement::Block(body) => out.push(Statement::Block(self.generator_block(body)?)),
                _ => return None,
            }
        }
        Some(out)
    }
    /// The loop's own body, inside a one-pass `while`: its `continue` ends the pass, its `break`
    /// stops the generator too. Loops of its own keep their `break` and `continue`.
    /// None when a `break` or `continue` of the loop sits in a form not rewritten here.
    fn user_block(&self, statements: &[Statement]) -> Option<Vec<Statement>> {
        let mut out = Vec::new();
        for statement in statements {
            match statement {
                Statement::Continue(at) => out.push(Statement::Break(at.clone())),
                Statement::Break(_) => out.extend(self.leave()),
                Statement::If { condition, yes, no } => out.push(Statement::If { condition: condition.clone(), yes: self.user_block(yes)?, no: self.user_block(no)? }),
                Statement::Match { value, arms } => {
                    let mut lowered = Vec::new();
                    for arm in arms { lowered.push(a::MatchArm { body: self.user_block(&arm.body)?, ..arm.clone() }); }
                    out.push(Statement::Match { value: value.clone(), arms: lowered });
                }
                Statement::Block(body) => out.push(Statement::Block(self.user_block(body)?)),
                Statement::Using { mutable, name, ty, value, body } => out.push(Statement::Using { mutable: *mutable, name: name.clone(), ty: ty.clone(), value: value.clone(), body: self.user_block(body)? }),
                Statement::Guard { value, variant, binding, ty, failure } => out.push(Statement::Guard { value: value.clone(), variant: variant.clone(), binding: binding.clone(), ty: ty.clone(), failure: a::MatchArm { body: self.user_block(&failure.body)?, ..failure.clone() } }),
                // Loops of the body's own keep their `break` and `continue`.
                Statement::While { .. } | Statement::For { .. } => out.push(statement.clone()),
                other => { if exits(other) { return None; } out.push(other.clone()); }
            }
        }
        Some(out)
    }
}

/// Whether a `break` or `continue` outside any loop is somewhere in this statement.
fn exits(statement: &Statement) -> bool {
    match statement {
        Statement::Break(_) | Statement::Continue(_) => true,
        Statement::While { .. } | Statement::For { .. } => false,
        Statement::If { yes, no, .. } => yes.iter().chain(no).any(exits),
        Statement::Match { arms, .. } => arms.iter().any(|arm| arm.body.iter().any(exits)),
        Statement::Block(body) | Statement::Using { body, .. } => body.iter().any(exits),
        Statement::Guard { failure, .. } => failure.body.iter().any(exits),
        Statement::Choose { inner, .. } => exits(inner),
        _ => false,
    }
}

fn typed_plainly(statements: &[Statement]) -> bool {
    let plain = |ty: &Option<a::Type>| ty.as_ref().is_none_or(|t| matches!(t, a::Type::Named(n, args) if args.is_empty() && matches!(n.as_str(), "U8" | "U16" | "U32" | "U64" | "I64" | "F64" | "Bool")));
    statements.iter().all(|statement| match statement {
        Statement::Bind { ty, .. } => plain(ty),
        Statement::If { yes, no, .. } => typed_plainly(yes) && typed_plainly(no),
        Statement::While { body, .. } | Statement::For { body, .. } | Statement::Block(body) => typed_plainly(body),
        Statement::Match { arms, .. } => arms.iter().all(|arm| typed_plainly(&arm.body)),
        _ => true,
    })
}
