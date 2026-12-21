//! A hidden tag can enter the program only at a checked view conversion.
//! Inspect the checked program once, before instance expansion. In particular
//! a downstream impl that no conversion targets must not root its code.
//! This is conservative for conversions in unused bodies.
use super::super::logical_visit::Visit;
use super::{Expr, InstanceCall, Program, Stmt, Ty, Value};
use std::collections::BTreeSet;

#[derive(Default)]
struct Tags(BTreeSet<(u32, u8)>);

impl Visit for Tags {
    fn operation(&mut self, e: &Expr) {
        if let (Ty::Sum(id), Value::Sum { arm, .. }) = (e.ty, &e.kind) {
            self.0.insert((id, *arm));
        }
    }

    fn call(&mut self, call: &InstanceCall, _: bool) {
        for arg in &call.args {
            self.expr(arg);
        }
    }
}

pub(super) fn restrict(p: &mut Program) {
    if !p.functions.iter().any(|f| f.name.starts_with("Dyn#")) {
        return;
    }
    let mut tags = Tags::default();
    for f in &p.functions {
        tags.block(&f.body);
    }
    for f in &mut p.functions {
        if !f.name.starts_with("Dyn#") || f.contract.is_some() {
            continue;
        }
        let Some(Ty::Borrow { pointee, .. }) = f.params.first() else {
            continue;
        };
        let Ty::Sum(id) = pointee.ty() else { continue };
        if !p
            .types
            .nominal(pointee.ty())
            .is_some_and(|n| n.starts_with("Dyn#"))
        {
            continue;
        }
        let [Stmt::Match { arms, .. }] = std::sync::Arc::make_mut(&mut f.body).as_mut_slice()
        else {
            continue;
        };
        for (index, arm) in arms.iter_mut().enumerate() {
            if !tags.0.contains(&(id, index as u8)) {
                arm.body = vec![Stmt::Trap(crate::ast::Site {
                    span: 0..0,
                    why: crate::ast::Why::Lowered,
                })];
            }
        }
    }
}
