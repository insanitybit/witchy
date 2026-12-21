//! A named refinement has one inaccessible field. Conversion is a
//! contracted call, so every producer must establish the predicate.
use super::{logical_body::Ty, semantic_types::Types};
use crate::ast::*;

pub(super) const PREFIX: &str = "#refine#";

pub(super) fn constructor(name: &str) -> String {
    format!("{PREFIX}{name}")
}

impl Types {
    pub(super) fn refinement(&self, ty: Ty) -> Option<(&str, Ty)> {
        let record = self.get(ty)?;
        if record.fields.first()?.name != "#scalar" {
            return None;
        }
        Some((self.nominal(ty)?, record.fields[0].ty))
    }
}

pub(super) fn prepare(program: &mut Program) {
    let mut conversions = vec![];
    for d in &program.declarations {
        let Declaration::Record {
            name,
            module,
            span,
            fields,
            conditions,
            ..
        } = d
        else {
            continue;
        };
        if !fields.first().is_some_and(|(n, _)| n == "#scalar") {
            continue;
        }
        let at = |kind| Expr {
            kind,
            span: span.clone(),
        };
        let var = |n: &str| at(Expression::Name(n.into()));
        let built = at(Expression::Call(Box::new(var(name)), vec![var("#input")]));
        let mut f = Function::generated(
            constructor(name),
            *module,
            span,
            vec![
                Statement::Proof(vec![ProofStep::Auto]),
                Statement::Return(Some(built), span.clone()),
            ],
        );
        f.parameters.push(("#input".into(), fields[0].1.clone()));
        f.defaults.push(None);
        f.result = Type::Named(name.clone(), vec![]);
        f.requires = conditions.clone();
        for clause in &mut f.requires {
            clause.visit_mut(&mut |e| {
                if matches!(&e.kind, Expression::Name(n) if n=="#scalar") {
                    e.kind = Expression::Name("#input".into());
                }
                false
            });
        }
        let scalar = at(Expression::Field(Box::new(var("result")), "#scalar".into()));
        let equal = at(Expression::Binary(
            "==",
            Box::new(scalar),
            Box::new(var("#input")),
        ));
        f.ensures.push(Postcondition {
            kind: PostconditionKind::Predicate(equal),
            span: span.clone(),
        });
        conversions.push(Declaration::Function(f));
    }
    program.declarations.extend(conversions);
}
