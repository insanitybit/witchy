//! A local kept as its parts.
//!
//! A generator's field says which local a reference borrows, not which part of it, so a step that
//! changes `pair.right` while `&pair.left` is kept is refused (`pinned.rs`). Where each use of the
//! local names one part of it, or reads the whole, it is written again with a local for each part
//! (`pair.left`, `all[0]`), and the generator is checked and lowered anew from that body. Nothing is
//! taken on trust: what is checked is the body with the parts.
use super::{rewrite, scalar};
use crate::ast::*;
use crate::diagnostic::Diagnostic;

/// What a local is made of.
#[derive(Clone, PartialEq)]
enum Shape { Record(String, Vec<(String, Type)>), Array(Type, u64) }

impl Shape {
    fn parts(&self, local: &str) -> Vec<(String, Type)> {
        match self {
            Shape::Record(_, fields) => fields.iter().map(|(f, t)| (format!("{local}.{f}"), t.clone())).collect(),
            Shape::Array(element, length) => (0..*length).map(|k| (format!("{local}[{k}]"), element.clone())).collect(),
        }
    }
    /// The values of a literal of it.
    fn values(&self, value: &Expr) -> Option<Vec<Expr>> {
        match (self, &value.kind) {
            (Shape::Record(record, fields), Expression::Call(callee, values)) if matches!(&callee.kind, Expression::Name(n) if n == record) && values.len() == fields.len() => Some(values.clone()),
            (Shape::Array(_, length), Expression::Array(values)) if values.len() as u64 == *length => Some(values.clone()),
            _ => None,
        }
    }
}

/// The local a refusal says has parts used apart.
pub(crate) fn refused(refusal: &Diagnostic) -> Option<String> {
    let mut quoted = refusal.message.split('`').skip(1).step_by(2);
    if refusal.message.contains("` is changed here while a reference into it is kept past a `yield`") { return quoted.next().map(str::to_owned); }
    if refusal.message.contains("holds something else that is still read later") || refusal.message.contains("the generator keeps the two side by side") { return quoted.nth(2).map(str::to_owned); }
    None
}
/// Writes `local` as its parts, or gives `None` where it is used in a way that needs it whole.
/// `record`: the fields of a record of the generator's own file that is no more than them.
pub(crate) fn split(f: &Function, local: &str, record: &dyn Fn(&str) -> Option<Vec<(String, Type)>>) -> Option<Function> {
    if f.parameters.iter().any(|(n, _)| n == local) { return None; }
    let (mut shape, mut times) = (None, 0);
    let mut body = rewrite(f.body.clone(), &mut |statement| {
        let Statement::Bind { mutable, name, ty, value, proof: None } = &statement else { return vec![statement] };
        if name != local { return vec![statement]; }
        times += 1;
        let made = match (ty, &value.kind) {
            (Some(Type::Array { element, length }), _) if *length <= 16 => Some(Shape::Array((**element).clone(), *length)),
            (Some(Type::Named(n, arguments)), _) if arguments.is_empty() => record(n).map(|fields| Shape::Record(n.clone(), fields)),
            (None, Expression::Call(callee, _)) if let Expression::Name(n) = &callee.kind => record(n).map(|fields| Shape::Record(n.clone(), fields)),
            _ => None,
        };
        let Some(made) = made.filter(|made| made.parts(local).iter().all(|(_, ty)| scalar(ty))) else { return vec![statement] };
        let Some(values) = made.values(value) else { return vec![statement] };
        let binds = made.parts(local).into_iter().zip(values).map(|((name, ty), value)| Statement::Bind { mutable: *mutable, name, ty: Some(ty), value, proof: None }).collect();
        shape = Some(made);
        binds
    });
    let shape = shape.filter(|_| times == 1)?;
    let parts = shape.parts(local);
    let named = |e: &Expr| matches!(&e.kind, Expression::Name(n) if n == local);
    let mut whole = false;
    for statement in &mut body {
        statement.visit_exprs_mut(&mut |e| {
            let span = e.span.clone();
            let part = match &e.kind {
                Expression::Field(inner, f) if named(inner) => Some(format!("{local}.{f}")),
                Expression::Index(inner, at) if named(inner) => Some(if let Expression::Integer(k) = &at.kind { format!("{local}[{k}]") } else { String::new() }),
                // Lent whole, or a method's receiver.
                Expression::Unary("&" | "&mut", inner) if named(inner) => Some(String::new()),
                _ => None,
            };
            if let Some(part) = part {
                if parts.iter().any(|(n, _)| *n == part) { e.kind = Expression::Name(part); } else { whole = true; }
                return true;
            }
            if !named(e) { return false; }
            // Read whole: these are numbers, so it is a copy made of them.
            let values = parts.iter().map(|(n, _)| Expr { kind: Expression::Name(n.clone()), span: span.clone() }).collect();
            e.kind = match &shape {
                Shape::Record(record, _) => Expression::Call(Box::new(Expr { kind: Expression::Name(record.clone()), span }), values),
                Shape::Array(..) => Expression::Array(values),
            };
            true
        });
    }
    // A name left anywhere (a closure, a place given a new value whole) keeps it as it is.
    let left = format!("{body:?}");
    if whole || left.contains(&format!("{local:?}")) { return None; }
    let mut assigned = false;
    rewrite(body.clone(), &mut |statement| { assigned |= matches!(&statement, Statement::Assign { target, .. } if matches!(target.kind, Expression::Call(..) | Expression::Array(_))); vec![statement] });
    if assigned { return None; }
    Some(Function { body, ..f.clone() })
}
